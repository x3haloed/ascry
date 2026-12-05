# Viewer UX proposal: session controls, zoom, and keys

Status: proposal. Each interaction below enters the [UX evidence
loop](beta-target.md#ux-evidence-loop) as a reversible experiment before it is
built to project standards.

## Problem

The Beta bar is replacing NoMachine for routine personal use. Three viewer
problems stand in the way:

1. **Session controls in full screen.** Once the remote desktop fills the
   screen, there is no obvious way to reach Ascry's own controls without
   colliding with the remote desktop's edges, menus, and shortcuts.
2. **Seeing detail on a dense remote screen.** When the host display has more
   pixels than the client window, text becomes unreadable and there is no
   intuitive way to zoom in.
3. **Keys the local OS keeps for itself.** Cmd-Tab, Ctrl+Alt+Del, Mission
   Control, and cross-platform modifier differences either never reach the host
   or arrive meaning the wrong thing.

## Where the viewer is today

- The viewer is a `minifb` window (`open_sized_viewer_window` in
  `apps/ascry/src/stream.rs`). The decoded frame is handed to
  `update_with_buffer` and **stretched to whatever size the window is**, so the
  picture is distorted unless the window happens to match the host's aspect
  ratio.
- The only viewer control is **Display ▸ Match Host Aspect Ratio**, which
  replaces the window with one sized to the host's aspect ratio. On macOS the
  menu is installed only once because `minifb` menus live at application scope.
- Session statistics (fps, updates/s, bitrate) are written into the window
  title once per second.
- Pointer coordinates are scaled linearly from the window to the frame size.
- The platform paste shortcut (Cmd+V / Ctrl+V) is the one local shortcut Ascry
  intercepts. It sends the local clipboard instead of the key chord.
- Every other key is forwarded. On macOS, AppKit events come from a monitor
  scoped to the viewer window (`macos_viewer_input.m`). Keys the OS consumes
  before the window sees them (Cmd-Tab, Cmd-Space, Mission Control) never reach
  the host.
- Losing key-window status sends `ReleaseAll`, so modifiers held when focus
  leaves do not stick on the host. That is a stuck-modifier safeguard that some
  shipping viewers lack, and it must survive every change below.
- The protocol negotiates resolution bounds and codecs, but the client is not
  told the **host's operating system**, and there is no message asking the host
  to **change its display resolution**.

## What the established viewers teach

A summary of research on Parsec, Windows App (RDP), Jump Desktop, Screens 5,
Moonlight, TeamViewer, Chrome Remote Desktop, and Apple Screen Sharing:

- **A full-width bar that appears when the pointer touches the top edge is the
  most complained-about pattern.** It covers browser tabs and fires by
  accident. Microsoft responded by letting users dock the bar on any edge,
  choose when it expands, and summon it with a hotkey.
- **A reserved hotkey that opens an overlay is the power-user favourite.**
  Parsec uses Cmd+Shift+M. Moonlight puts every control under one
  Ctrl+Alt+Shift prefix so its shortcuts never collide with the remote's.
- **The best-received answer to zoom is not needing it.** Matching the remote
  resolution to the client window (Jump's "Match Display Resolution", Screens
  5.10, Apple's Dynamic Resolution) earned the clearest praise. Manual zoom is
  the fallback, and it must zoom the remote picture, not the whole app.
- **Automatic Mac↔Windows shortcut translation** is Jump's most praised keyboard
  feature. Its hand-built custom conversions draw the most support questions.
- **Stuck modifiers** are a reason users quit viewers.

## Proposal

### 1. Session controls: one escape chord, one handle, native menus

#### The escape chord

Reserve **one modifier prefix for Ascry**. Keys pressed with it are handled by
the viewer and never forwarded to the host.

| Client OS | Prefix |
|---|---|
| macOS | Ctrl+Option+Cmd |
| Windows, Linux | Ctrl+Alt+Shift |

| Prefix + key | Action |
|---|---|
| **M** | Open the session menu (the overlay below) |
| **F** | Toggle full screen |
| **0** | Fit to window |
| **1** | Actual pixels (1:1) |
| **=** / **-** | Zoom in / out |
| **K** | Toggle full keyboard capture (see §3) |
| **D** | Send Ctrl+Alt+Del to a Windows host |
| **Q** | Disconnect |

Rules:

- The prefix is chosen because applications rarely bind all three modifiers.
  It should be configurable later, but one fixed default ships first.
- When the prefix matches, the viewer sends `ReleaseAll` before running the
  action, the same way the paste chord does today. Partially pressed modifiers
  then cannot leak to the host.
- The chord works in every state, including full keyboard capture. It is the
  guaranteed way back to Ascry's controls.
- The paste chord stays as it is. It is the one deliberately bare shortcut,
  because pasting is frequent and the security model already requires it to be
  explicit.

#### The handle

In full screen, show a **small pill, not a bar**, centred on one edge:

- Default edge: top. The user can drag it to any edge, and the viewer
  remembers the choice per remembered computer.
- It appears after the pointer rests near it for about **400 ms**, or on
  click. Touching the edge on the way to a browser tab never opens it.
- Clicking it opens the same menu as Prefix+M.
- The pill fades during active input and reappears briefly when full screen
  starts, so users learn where it is.
- Options: *Show on hover* (default), *Show on click only*, *Always shown*,
  *Hidden (chord only)*.

#### The session menu (overlay)

One menu, reached from the handle or Prefix+M, grouped by intent:

- **Display:** Fit · Actual pixels · Zoom level · Match resolution (when the
  host supports it) · Full screen.
- **Keys:** Full keyboard capture on/off · Send special key ▸ (list in §3) ·
  Key translation mode.
- **Clipboard:** Paste local clipboard · Copy remote clipboard (when that
  lands).
- **Session:** Connection stats (moving out of the title bar) · Disconnect.

Every item lists its chord, so the menu teaches the shortcuts.

#### Native menus

On macOS, put the same groups in the application menu bar (**View**, **Keys**,
**Session**). Native full screen already reveals the menu bar at the top edge,
as Apple Screen Sharing does, which gives a third, zero-cost way in. On Windows
and Linux, the windowed title bar keeps the menus. The overlay is the
full-screen path.

### 2. Display and zoom

#### Scaling modes

| Mode | Behaviour | Prerequisite |
|---|---|---|
| **Fit** (new default) | Whole remote screen visible, aspect preserved, letterboxed in black. Replaces today's stretching. | Viewer only |
| **Actual pixels** | One host pixel per client pixel (Retina-aware). Pan as described below. | Viewer only |
| **Match resolution** | The host changes its resolution, or a virtual display's, to match the client window, including Retina density. No zoom needed. | Protocol + host work |

"Match Host Aspect Ratio" stays as *Snap window to host shape* in windowed
mode, but Fit makes it a convenience rather than a correction.

#### Zoom on top of Fit

- **Trackpad pinch** zooms the picture around the pointer. The protocol does
  not carry gestures today, so pinch is free to be a local action. If gesture
  forwarding is ever added, it becomes the choice that local zoom yields to.
- **Prefix + = / - / 0 / 1** for keyboard and mouse users. Ctrl/Cmd+scroll is
  deliberately *not* used: remote browsers and editors need it.
- **Panning while zoomed:** the view follows the pointer when it comes within
  about 10% of an edge, at a speed proportional to the depth. Two-finger
  scrolling keeps going to the remote, so scrolling inside remote apps still
  works while zoomed.
- A transient zoom badge (for example "200%") appears on change and fades.
- Zoom is clamped between Fit and 4× Actual pixels.

#### Coordinate mapping

Fit, letterboxing, zoom, and panning all change the window-to-frame mapping
used for pointer input. That mapping should become one explicit transform
shared by drawing and input. Pointer positions over the letterbox clamp to the
frame's edge, so dragging off the edge of the remote screen behaves like a
local screen edge.

### 3. Keys

#### Two capture levels

| Level | What reaches the host | Cost |
|---|---|---|
| **Standard** (default) | Everything the viewer window receives today. Cmd-Tab, Cmd-Space, and Mission Control stay with the local Mac. | None |
| **Full capture** (Prefix+K, per-computer setting) | Also OS-reserved shortcuts while the viewer is focused and in full screen. | macOS: an event tap that needs Accessibility permission. Windows: a low-level keyboard hook. Linux/X11: a keyboard grab. |

Full capture is the Parsec "immersive" and Chrome "send system keys" pattern.
Users ask for it constantly, but it needs a permission, so it is opt-in and
explains the permission when first enabled. The escape chord still works in
this mode.

#### Modifier translation

Default behaviour depends on the client/host pair, so the protocol needs to
tell the client the host's OS (see Prerequisites).

| Client → Host | Default |
|---|---|
| Same OS | Pass keys through unchanged |
| macOS → Windows/Linux | **Mac-style:** Cmd shortcuts arrive as Ctrl (Cmd+C → Ctrl+C). Only the modifier changes, never the meaning: Cmd+Q becomes Ctrl+Q, not Alt+F4. Option → Alt. The physical Ctrl key stays Ctrl. |
| Windows/Linux → macOS | **PC-style:** Ctrl shortcuts arrive as Cmd. Alt → Option. The Windows key becomes Ctrl. |

- The translation applies to modifier+key chords, not to lone modifiers. Games
  and apps that read raw Ctrl keep working.
- A per-computer switch, **Keys ▸ Translate shortcuts / Send keys exactly**,
  covers the remaining cases. Arbitrary custom mapping tables are out of scope
  for Beta. They are the part of Jump's feature that generates the most
  confusion.

#### Send special key

The session menu offers the keys that cannot be typed or would be intercepted:

- **Windows host:** Ctrl+Alt+Del (needs the host service to raise the secure
  attention sequence), Win key, Win+L lock, Alt+Tab, Print Screen.
- **macOS host:** Cmd-Tab, Cmd-Space, Mission Control, Lock screen
  (Ctrl+Cmd+Q), Force Quit (Opt+Cmd+Esc).
- **Linux host:** Super, Ctrl+Alt+F1–F7 virtual terminal switch (console
  sessions only).
- **Any host:** F1–F12, Esc, Insert, Delete, Home/End, Page Up/Down. These
  matter for compact Mac keyboards.

#### Safety invariants

- Every transition that changes who owns the keyboard sends `ReleaseAll`:
  focus loss (as today), the escape chord, entering or leaving full capture,
  opening the overlay, and disconnect.
- While the overlay is open, keys go to the overlay, not the host.

## Prerequisites

1. **A viewer surface that can composite an overlay.** `minifb` draws one pixel
   buffer into a window. It has no scaling transform, no native full-screen
   control, and no way to draw UI above the video. Options:
   - Draw the overlay and letterboxing into the frame buffer on the CPU
     (cheapest to try, wasteful at 4K, still no real zoom filtering).
   - Present frames through `wgpu`, which `eframe` already brings in for the
     main GUI. That adds GPU scaling and filtering for zoom, and the overlay can
     be drawn with `egui`.

   The `wgpu` route is recommended. It also removes the macOS menu
   duplication workaround. It is the largest single piece of this proposal.
2. **Host OS in the session negotiation.** The client needs it to choose a key
   translation and to show the right special-key list. This is a small
   addition next to the existing media offer and selection.
3. **A host resolution-change message** for Match resolution, including
   restoring the original mode on disconnect. On macOS this naturally pairs
   with a virtual display. This is the furthest-out item and should not block
   the rest.
4. **Platform input grabs** for full capture, each behind its permission
   prompt.

## Sequencing

| Phase | Ships | Needs |
|---|---|---|
| **A** | Fit with letterboxing · escape chord · full-screen toggle · native menus on macOS · Send special key (unchanged keys) · stats moved out of the title | Viewer only |
| **B** | Overlay handle and menu · pinch, keyboard zoom, and edge panning · Actual pixels | `wgpu` viewer surface |
| **C** | Modifier translation · OS-specific special-key lists | Host OS in negotiation |
| **D** | Full keyboard capture | Per-platform grabs and permissions |
| **E** | Match resolution · virtual displays | Host resolution control |

Phase A is valuable on its own and needs no protocol change.

## Evidence-loop experiments

Each experiment is one bounded real task, run as a reversible experiment
before the interaction is built properly.

1. **Reach controls without looking.** In full screen on a 4K host, with a
   browser on the remote, disconnect and then reconnect. Watch for: does the
   user try the top edge, the menu bar, or a key? Does the handle ever open by
   accident when they click a tab?
2. **Read small text.** From a laptop to a 4K host, read a line in a terminal,
   then scroll a remote document while zoomed. Watch for: does pinch feel
   natural? Does edge panning overshoot? Does scrolling still go to the remote?
3. **Cross-platform muscle memory.** From a Mac to a Windows host, copy and
   paste within the remote, switch remote apps, and lock the remote. Watch for:
   which chords the user tries first, and whether translation ever surprises
   them.
4. **Escape under capture.** With full capture on, Cmd-Tab between remote apps,
   then get back to the local Mac. Watch for: does the user find the chord?
   Does anything stick?

## Open questions

- Is the triple-modifier prefix comfortable enough to use regularly, or should
  a single rarely used key (for example Right Option or Right Ctrl, as Hyper-V
  and VirtualBox do) be the release key instead?
- Should Fit or Actual pixels be the default when the client window is already
  larger than the host display?
- Should the handle's edge and the capture level be remembered per computer or
  globally?
