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

## Prediction errors

<!--
Keep only material, unresolved disagreements with reality.

### Short identifying phrase

- **Expected:**
- **Observed:**
- **Uncertain:**
- **Evidence:**
-->

### Installed-version skew has no product-owned recovery path

- **Expected:** Conservative non-overwriting installation would remain compatible with safe, routine alpha upgrades.
- **Observed:** A newer `log` configuration field caused the older installed Linux host to restart-fail until its binary was manually replaced; keeping macOS, Linux, and Windows current again required three bespoke deployment sequences.
- **Uncertain:** Which explicit atomic upgrade and service-restart contract can safely update the shared host/client binary on all three platforms, especially while the Windows host executable is running.
- **Evidence:** The Linux user service rejected `log` as unknown on 2026-08-13, then recovered immediately after a same-filesystem binary replacement; current installers intentionally refuse a different existing binary.
