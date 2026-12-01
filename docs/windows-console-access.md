# Windows login, lock, and credential-screen access

By default, `ascry install-host` registers a per-user `AscryHost` Task Scheduler
task running with `InteractiveToken` and `LeastPrivilege`. On Windows 10/11, the
lock-screen curtain (`LockApp.exe`) still renders on the user's `WinSta0\Default`
desktop, so a least-privilege host can display the locked wallpaper. Once the
curtain is dismissed for PIN/password entry (`LogonUI.exe`), or when Windows
shows a pre-login screen, Ctrl+Alt+Del screen, or UAC prompt, Windows switches
the active input desktop to **`WinSta0\Winlogon`** (the Secure Desktop). A
least-privilege user process cannot open `WinSta0\Winlogon`, duplicate its
frames, or inject input into it.

The Windows console service (`AscryConsole`) solves this with the same
supervisor/worker architecture used by [Linux console access](linux-console-access.md):

- A `LocalSystem` Windows service (`ascry supervise-console`) runs in Session 0,
  starts automatically at boot, and tracks `WTSGetActiveConsoleSessionId()` plus
  `SERVICE_CONTROL_SESSIONCHANGE` events.
- For the active physical console session (`Session >= 1`), the supervisor
  duplicates its `LocalSystem` token with `TokenSessionId` set to that session
  and spawns `ascry serve-console-session` attached to `WinSta0` with an
  inherited stdin lifetime pipe.
- Inside the worker, both DXGI Desktop Duplication / GDI capture and `SendInput`
  follow `OpenInputDesktop` + `SetThreadDesktop` across `WinSta0\Default` and
  `WinSta0\Winlogon`. When a desktop switch invalidates Desktop Duplication
  (`DXGI_ERROR_ACCESS_LOST`), Ascry reattaches to the active desktop, reopens
  D3D11 Desktop Duplication, and reinitializes Media Foundation H.264 on the new
  device without disconnecting the viewer.
- Pressing **Ctrl+Alt+Del** (or clicking **Send Ctrl+Alt+Del** in the viewer
  sidebar) releases held modifiers and calls `SendSAS(FALSE)` via `sas.dll`.
- Authentication to Ascry grants access to the visible physical console; Windows
  still performs the normal interactive OS authentication. Ascry never stores
  the Windows password or PIN, and host logs do not record key-usage values.

## Security boundary

- The service binary (`C:\Program Files\Ascry\console\ascry.exe`) and its
  configuration/identity directory (`C:\ProgramData\Ascry\console\`) are created
  with a protected DACL (`D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)`) that removes
  inherited permissions and grants access **only** to `NT AUTHORITY\SYSTEM` and
  `BUILTIN\Administrators`. Standard users cannot read `host.key` or replace the
  executable or authorized-client list.
- `install-console-host` copies the existing host identity and authorized
  clients from your user `host.conf` and refuses to overwrite an existing
  console installation.
- `install-console-host` enables service Software SAS generation by setting bit
  `0x1` on
  `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System\SoftwareSASGeneration`
  (preserving bit `0x2` for Ease of Access if already set).

## Install once as an Administrator

1. Build the release binary on Windows (for example with
   `packaging\windows\build-msvc.cmd` or `cargo build --release --locked --bin ascry`).
2. Open an **elevated PowerShell (Run as Administrator)** and run:

   ```powershell
   .\packaging\windows\install-console-host.ps1 `
     -Binary .\target\release\ascry.exe `
     -Config "$env:APPDATA\Ascry\host.conf"
   ```

   Or perform the steps explicitly from an elevated command prompt:

   ```cmd
   schtasks /End /TN AscryHost
   schtasks /Change /TN AscryHost /Disable
   target\release\ascry.exe install-console-host "%APPDATA%\Ascry\host.conf"
   sc start AscryConsole
   sc query AscryConsole
   ```

   > **Note:** Stop and disable the old per-user `AscryHost` scheduled task so
   > it does not compete for the same listening port (`4949`). Future client
   > authorization or revocation must update
   > `C:\ProgramData\Ascry\console\host.conf`, followed by `sc stop AscryConsole`
   > and `sc start AscryConsole`.

## Updating the installed console binary

To update while preserving `C:\ProgramData\Ascry\console\host.key` and
`host.conf`, run as Administrator:

```powershell
.\packaging\windows\install-console-host.ps1 -Binary .\target\release\ascry.exe -Update
```

Or manually:

```cmd
sc stop AscryConsole
copy /Y target\release\ascry.exe "C:\Program Files\Ascry\console\ascry.exe"
sc start AscryConsole
```

## Rollback to the per-user scheduled task

From an elevated Administrator prompt:

```cmd
sc stop AscryConsole
sc config AscryConsole start= disabled
schtasks /Change /TN AscryHost /Enable
schtasks /Run /TN AscryHost
```

To remove the service completely after stopping it:

```cmd
sc delete AscryConsole
```

## Diagnostics

- Check service state: `sc query AscryConsole`
- Inspect host logs: `C:\ProgramData\Ascry\console\host.log` (readable as
  Administrator).
