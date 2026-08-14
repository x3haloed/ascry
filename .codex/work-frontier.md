# Work Frontier

<!--
Keep only decision-relevant state that is not already authoritative in the repository.
Delete these comments after they are no longer useful.
-->

## Outcome

A person can use Ascry to access and manage their own computers from elsewhere—both at home and while traveling—across a mixed macOS, Windows, and Linux environment, without depending on a paid remote-desktop product.

## Goal invariants

- **Invariant:** Ascry is for a person accessing computers they own or control; workflows for remote support and shared team workstations must not drive the product.
  **Evidence:** The project owner identified themself as the first user and explicitly excluded remote technical support and team workstation access.

- **Invariant:** A publish-ready Ascry supports macOS, Windows, and popular Linux distributions as first-class target platforms; every supported platform can act as both host and client in any cross-platform combination.
  **Evidence:** Compatibility with all three is an explicit part of the vision, and the owner confirmed the required any-to-any host/client model.

- **Invariant:** Ascry can provide high-end interactive streaming performance on par with Moonlight, GeForce streaming, and Steam game streaming when the endpoints and network permit it.
  **Evidence:** The project owner explicitly identified this performance ceiling as a key part of the vision.

- **Invariant:** Ascry adapts down to a minimal viable remote-access experience when bandwidth or endpoint hardware is constrained.
  **Evidence:** The project owner explicitly identified graceful scaling under scarce bandwidth and hardware as a key part of the vision.

- **Invariant:** Remote access works both on the host's local network and from elsewhere.
  **Evidence:** These are the two access contexts reported by the first user. Reaching hosts through an existing VPN is acceptable; built-in traversal or connection brokering would be desirable, but is not currently known to be constitutive of success.

- **Invariant:** A publish-ready Ascry remains usable without any vendor-operated account or service.
  **Evidence:** The project owner explicitly requires service-independent operation. Optional hosted capabilities may exist, but the core remote-access path cannot depend on them.

- **Invariant:** Ascry is open source and free for personal use.
  **Evidence:** The project owner explicitly requires both source availability and zero-cost personal use as part of replacing NoMachine.

- **Invariant:** Ascry supports unattended access, including reconnecting after the host logs out or reboots, without a person physically present to accept the connection.
  **Evidence:** The project owner explicitly confirmed unattended access as a core capability for managing their own computers remotely.

- **Invariant:** A remote connection exposes and controls the host's physical-console session; separate virtual desktop sessions are not required.
  **Evidence:** The project owner explicitly chose physical-console access rather than virtual sessions.

- **Invariant:** A publish-ready Ascry provides a usable desktop when the host has no physical monitor attached.
  **Evidence:** The project owner explicitly requires eventual headless-host operation. A synthetic display may support the physical-console session without creating a separate virtual user session.

- **Invariant:** Routine administration does not require commands and other text to be retyped character by character on the remote computer.
  **Evidence:** During real Windows setup, the project owner explicitly reported that lacking paste or a physical keyboard made continued administration unreasonably difficult.

- **Invariant:** Routine setup, pairing, connection, reconnection, and access management are available through an understandable graphical application without editing configuration files or using a shell.
  **Evidence:** The project owner accepted this as the defining Beta outcome and chose a computer-centered home with an obvious Add a computer action followed by a clear access/allow-access role choice.

- **Invariant:** When Ascry can safely determine or attempt the next setup action, it does so before asking the user to interpret instructions; recovery guidance is disclosed only where the attempted path cannot continue.
  **Evidence:** In direct UX evaluation, immediate nearby discovery followed by a single contextual invitation fallback made the pairing order feel causally obvious, while up-front instructions made the same steps feel out of order and more cognitively taxing.

- **Invariant:** Remote input is confined to deliberate interaction with the viewer; an unfocused viewer does not consume or forward local pointer or keyboard input.
  **Evidence:** In live Mac-to-Linux use through a nested NoMachine session, the project owner confirmed both working mouse and keyboard control and identified non-consumption while unfocused as crucial.

- **Invariant:** Ascry does not present a computer as ready for unattended access until the host has verified every local permission required for both viewing and control.
  **Evidence:** A live Mac host was paired and network-reachable but initially exposed only its wallpaper until Screen Recording was granted, then remained uncontrollable without separate input permission; either omission would strand a traveling user away from the physical machine.

- **Invariant:** The remote desktop remains legible and operable when host and client displays differ substantially in resolution or pixel density.
  **Evidence:** During a real MacBook-to-Mac-mini session, a post-login prompt on the higher-resolution host was too small in the viewer for the owner to read, preventing them from identifying the action they had just taken.

## Prediction errors

### Ad-hoc macOS upgrades invalidate host permissions

- **Expected:** Replacing Ascry.app at the same installed path with a new ad-hoc-signed build that has the same bundle identifier preserves its Screen Recording and Accessibility authorization.
- **Observed:** The permissioned GUI-owned host listened successfully, but replacing it with the next packaged build left the new GUI process running without a listener because permission preflight failed again. An explicit stable ad-hoc requirement reduced identity to the spoofable bundle identifier alone; a private local certificate required an opaque macOS trust-authorization prompt before it could become a valid signing identity.
- **Uncertain:** Whether a separately installed, deliberately stable host agent can isolate TCC authorization from routine GUI/client upgrades without making host-component upgrades unsafe or confusing.
- **Evidence:** PID 43984 hosted successfully after permission grant; after installing the next package, PIDs 44334 and 44372 ran from the same app path but neither bound port 4949. Two versioned probe apps accepted the same identifier-only ad-hoc requirement, while the disposable certificate probe blocked in `security add-trusted-cert` awaiting SecurityAgent authorization.

<!--
Keep only material, unresolved disagreements with reality.

### Short identifying phrase

- **Expected:**
- **Observed:**
- **Uncertain:**
- **Evidence:**
-->
