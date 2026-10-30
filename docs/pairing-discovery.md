# Pairing and discovery

Nearby discovery searches mDNS and UDP broadcast concurrently. Either transport
can supply results; endpoints are deduplicated by address and sorted by name.
Only failure of both transports is reported as a failed search. The graphical
application and `ascry discover` use this same search; `discover-udp` remains a
transport-specific diagnostic.

Address entry is available during a search, after an empty result, and after a
search error. It accepts DNS names, IPv4, IPv6, and explicit pairing ports. It
does not bypass the host's pairing window, encrypted handshake, verification
phrase, or approval. The default pairing port is 4950. Cancelled search results
carry an obsolete generation and cannot replace the current screen.

## Authorization and older hosts

Current durable hosts reread configured authorization on each new connection.
Legacy hosts cached that list when they started. Until the running service can
prove live-reload support, pairing conservatively refreshes the installed host
after saving authorization and before acknowledging success to the client.
This may interrupt an existing viewer, which can use its normal reconnect path.

If refresh fails, pairing removes the newly added authorization and does not
acknowledge success. The client therefore creates no profile and the same device
name can be retried. If rollback itself fails, the host reports the incomplete
device name and both errors so the owner can repair the configuration. Existing
authorizations are retained. Pairing is intended for an already installed host;
refresh failure is not silently treated as successful setup.

The client bounds handshake and initial details I/O to ten seconds, then allows
five minutes for host approval. These are socket I/O deadlines, not a hard
end-to-end wall-clock deadline for every possible slow peer.

## Verification

Focused workspace tests cover encrypted approval, refresh before success,
rollback and retry after refresh failure, pinned profile creation, per-connection
authorization changes, discovery merging and transport failures, address parsing,
and stale discovery results after cancellation.

On 2026-10-29, a disposable Mac mini advertisement was found independently by
mDNS and broadcast; the combined search returned one endpoint. Pairing by its
DNS name completed with matching phrases and a pinned profile. A stalled
handshake ended after ten seconds without creating a profile, while approval
delayed for eleven seconds still completed. The ordinary macOS GUI's manual
entry, validation, and return-to-search paths were exercised. The release UI
also exposed address entry during the initial search, and a separate temporary
fixture verified the discovery-error screen's route to address entry. The
fault-injection code is not part of the production source or binary.

The compatibility regression test uses real encrypted sockets and a simulated
legacy allowlist refresh. It verifies that refresh failure cannot produce a
successful client profile and that retry succeeds with the refreshed key.
It does not substitute for native supervisor testing on Windows and Linux.
