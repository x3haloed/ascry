//! System-managed Windows physical-console ownership.
//!
//! A `LocalSystem` Windows service (`AscryConsole`) runs in Session 0, watches
//! `WTSGetActiveConsoleSessionId()`, and launches the authenticated Ascry host
//! worker inside the active physical console session (`WinSta0`). Because the
//! worker runs with the `LocalSystem` token in the active console session, its
//! capture and input threads can switch across `WinSta0\Default` and
//! `WinSta0\Winlogon` (lock screen, credential entry, pre-login, UAC) without
//! dropping the viewer session.
#![cfg_attr(
    target_os = "windows",
    allow(
        unsafe_code,
        reason = "audited Win32 SCM, security-descriptor, and session-token boundary"
    )
)]

use std::error::Error;
use std::fmt::Write as _;
use std::path::Path;

#[cfg(target_os = "windows")]
use std::ffi::c_void;
#[cfg(target_os = "windows")]
use std::fs::{self, OpenOptions};
#[cfg(target_os = "windows")]
use std::io::{Read as _, Write as _};
#[cfg(target_os = "windows")]
use std::net::{Shutdown, TcpStream};
#[cfg(target_os = "windows")]
use std::os::windows::ffi::OsStrExt as _;
#[cfg(target_os = "windows")]
use std::path::PathBuf;
#[cfg(target_os = "windows")]
use std::sync::{Mutex, OnceLock};

#[cfg(target_os = "windows")]
use windows::Win32::Foundation::{
    CloseHandle, ERROR_CALL_NOT_IMPLEMENTED, ERROR_SUCCESS, HANDLE, HANDLE_FLAG_INHERIT, HLOCAL,
    LocalFree, NO_ERROR, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
#[cfg(target_os = "windows")]
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_FILE_OBJECT,
    SetNamedSecurityInfoW,
};
#[cfg(target_os = "windows")]
use windows::Win32::Security::{
    ACL, AllocateAndInitializeSid, CheckTokenMembership, DACL_SECURITY_INFORMATION,
    DuplicateTokenEx, FreeSid, GetSecurityDescriptorDacl, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SECURITY_NT_AUTHORITY, SecurityIdentification,
    SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY,
    TOKEN_DUPLICATE, TOKEN_QUERY, TokenPrimary, TokenSessionId,
};
#[cfg(target_os = "windows")]
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
#[cfg(target_os = "windows")]
use windows::Win32::System::Pipes::CreatePipe;
#[cfg(target_os = "windows")]
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE,
    RegCloseKey, RegCreateKeyExW, RegQueryValueExW, RegSetValueExW,
};
#[cfg(target_os = "windows")]
use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
#[cfg(target_os = "windows")]
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, CloseServiceHandle, CreateServiceW, OpenSCManagerW, OpenServiceW,
    RegisterServiceCtrlHandlerExW, SC_ACTION, SC_ACTION_RESTART, SC_HANDLE, SC_MANAGER_ALL_ACCESS,
    SERVICE_ACCEPT_SESSIONCHANGE, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS,
    SERVICE_AUTO_START, SERVICE_CONFIG_DESCRIPTION, SERVICE_CONFIG_FAILURE_ACTIONS,
    SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SESSIONCHANGE, SERVICE_CONTROL_SHUTDOWN,
    SERVICE_CONTROL_STOP, SERVICE_DESCRIPTIONW, SERVICE_ERROR_NORMAL, SERVICE_FAILURE_ACTIONSW,
    SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS,
    SERVICE_STATUS_CURRENT_STATE, SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING, SERVICE_STOPPED,
    SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus, StartServiceCtrlDispatcherW,
};
#[cfg(target_os = "windows")]
use windows::Win32::System::SystemServices::{
    DOMAIN_ALIAS_RID_ADMINS, MAXIMUM_ALLOWED, SECURITY_BUILTIN_DOMAIN_RID,
};
#[cfg(target_os = "windows")]
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateEventW, CreateProcessAsUserW,
    GetCurrentProcess, OpenProcessToken, PROCESS_INFORMATION, STARTF_USESHOWWINDOW,
    STARTF_USESTDHANDLES, STARTUPINFOW, SetEvent, TerminateProcess, WaitForMultipleObjects,
    WaitForSingleObject,
};
#[cfg(target_os = "windows")]
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
#[cfg(target_os = "windows")]
use windows::core::{BOOL, PCWSTR, PWSTR, w};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const SERVICE_NAME: &str = "AscryConsole";
#[cfg(target_os = "windows")]
const SERVICE_DISPLAY_NAME: &str = "Ascry Physical Console Host";
#[cfg(target_os = "windows")]
const SERVICE_DESCRIPTION: &str =
    "Supervises the authenticated Ascry host in the active Windows physical console session.";
/// Protected DACL: Full Access only to SYSTEM (SY) and Built-in Administrators (BA).
#[cfg(target_os = "windows")]
const ADMIN_SYSTEM_ONLY_SDDL: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
const INVALID_SESSION_ID: u32 = 0xFFFF_FFFF;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const fn select_console_session(raw_session_id: u32) -> Option<u32> {
    if raw_session_id == 0 || raw_session_id == INVALID_SESSION_ID {
        None
    } else {
        Some(raw_session_id)
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const fn updated_sas_policy(existing: Option<u32>) -> u32 {
    // Bit 0 (1): allow services to generate Software SAS. Preserve Ease of Access bit (2) if set.
    match existing {
        Some(value) => value | 1,
        None => 1,
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn normalize_windows_path(path: &Path) -> Result<String> {
    let text = path
        .to_str()
        .ok_or("Windows console paths must be valid UTF-8")?;
    let stripped = text.strip_prefix(r"\\?\").unwrap_or(text);
    if stripped.contains(['\0', '\r', '\n', '"']) {
        return Err("Windows console paths cannot contain quotes or control characters".into());
    }
    Ok(stripped.to_owned())
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn format_service_command(binary: &Path) -> Result<String> {
    let binary = normalize_windows_path(binary)?;
    Ok(format!("\"{binary}\" supervise-console"))
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn format_worker_command(binary: &Path, config: &Path) -> Result<String> {
    let binary = normalize_windows_path(binary)?;
    let config = normalize_windows_path(config)?;
    Ok(format!("\"{binary}\" serve-console-session \"{config}\""))
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn render_console_config(config: &super::host_config::HostConfig) -> Result<String> {
    let media = match config.media_mode {
        ascry_protocol::MediaMode::AdaptiveQoi => "adaptive-qoi",
        ascry_protocol::MediaMode::H264 => "h264",
        _ => return Err("unsupported console media mode".into()),
    };
    let mut contents = format!(
        "identity = host.key\nlog = host.log\nbind = {}\ntarget_fps = {}\nmedia = {media}\n",
        config.bind_address, config.target_fps
    );
    for client in &config.authorized_clients {
        writeln!(
            contents,
            "authorized_client = {} {}",
            client.name,
            super::identity::encode_key(&client.key)
        )?;
    }
    Ok(contents)
}

#[cfg(target_os = "windows")]
fn console_binary_path() -> Result<PathBuf> {
    let program_files = PathBuf::from(
        std::env::var_os("ProgramFiles").ok_or("ProgramFiles environment variable is not set")?,
    );
    Ok(program_files.join("Ascry").join("console").join("ascry.exe"))
}

#[cfg(target_os = "windows")]
fn console_config_dir() -> Result<PathBuf> {
    let program_data = PathBuf::from(
        std::env::var_os("ProgramData").ok_or("ProgramData environment variable is not set")?,
    );
    Ok(program_data.join("Ascry").join("console"))
}

#[cfg(target_os = "windows")]
fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

#[cfg(target_os = "windows")]
fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

#[cfg(target_os = "windows")]
struct OwnedHandle(HANDLE);

#[cfg(target_os = "windows")]
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

#[cfg(target_os = "windows")]
struct OwnedServiceHandle(SC_HANDLE);

#[cfg(target_os = "windows")]
impl Drop for OwnedServiceHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = CloseServiceHandle(self.0);
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn require_administrator() -> Result<()> {
    unsafe {
        let authority = SECURITY_NT_AUTHORITY;
        let mut admins_sid = PSID::default();
        AllocateAndInitializeSid(
            &raw const authority,
            2,
            u32::try_from(SECURITY_BUILTIN_DOMAIN_RID)?,
            u32::try_from(DOMAIN_ALIAS_RID_ADMINS)?,
            0,
            0,
            0,
            0,
            0,
            0,
            &raw mut admins_sid,
        )?;
        let mut is_member = BOOL(0);
        let check = CheckTokenMembership(None, admins_sid, &raw mut is_member);
        let _ = FreeSid(admins_sid);
        check?;
        if !is_member.as_bool() {
            return Err(
                "Windows console host installation requires an elevated Administrator terminal"
                    .into(),
            );
        }
        Ok(())
    }
}

#[cfg(target_os = "windows")]
fn apply_admin_system_acl(path: &Path) -> Result<()> {
    unsafe {
        let sddl = wide_null(ADMIN_SYSTEM_ONLY_SDDL);
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &raw mut descriptor,
            None,
        )?;
        let result = (|| -> Result<()> {
            let mut dacl_present = BOOL(0);
            let mut dacl_defaulted = BOOL(0);
            let mut dacl: *mut ACL = std::ptr::null_mut();
            GetSecurityDescriptorDacl(
                descriptor,
                &raw mut dacl_present,
                &raw mut dacl,
                &raw mut dacl_defaulted,
            )?;
            if !dacl_present.as_bool() || dacl.is_null() {
                return Err("SDDL did not produce a discretionary ACL".into());
            }
            let target = wide_path(path);
            let status = SetNamedSecurityInfoW(
                PCWSTR(target.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(dacl.cast_const()),
                None,
            );
            if status != ERROR_SUCCESS {
                return Err(format!(
                    "SetNamedSecurityInfoW failed for {}: {}",
                    path.display(),
                    windows::core::Error::from(status)
                )
                .into());
            }
            Ok(())
        })();
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        result
    }
}

#[cfg(target_os = "windows")]
fn write_protected_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    apply_admin_system_acl(path)
}

#[cfg(target_os = "windows")]
fn enable_service_sas_policy() -> Result<()> {
    unsafe {
        let mut key = HKEY::default();
        let status = RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System"),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            None,
            &raw mut key,
            None,
        );
        if status != ERROR_SUCCESS {
            return Err(format!(
                "could not open Windows System policy registry key: {}",
                windows::core::Error::from(status)
            )
            .into());
        }
        let result = (|| -> Result<()> {
            let mut existing = 0_u32;
            let mut size = u32::try_from(std::mem::size_of::<u32>())?;
            let mut value_type = REG_DWORD;
            let query = RegQueryValueExW(
                key,
                w!("SoftwareSASGeneration"),
                None,
                Some(&raw mut value_type),
                Some((&raw mut existing).cast::<u8>()),
                Some(&raw mut size),
            );
            let current = (query == ERROR_SUCCESS && value_type == REG_DWORD).then_some(existing);
            let desired = updated_sas_policy(current);
            let bytes = desired.to_le_bytes();
            let set = RegSetValueExW(
                key,
                w!("SoftwareSASGeneration"),
                None,
                REG_DWORD,
                Some(&bytes),
            );
            if set != ERROR_SUCCESS {
                return Err(format!(
                    "could not enable SoftwareSASGeneration for services: {}",
                    windows::core::Error::from(set)
                )
                .into());
            }
            Ok(())
        })();
        let _ = RegCloseKey(key);
        result
    }
}

#[cfg(target_os = "windows")]
fn service_exists() -> Result<bool> {
    unsafe {
        let manager = OwnedServiceHandle(OpenSCManagerW(
            PCWSTR::null(),
            PCWSTR::null(),
            SC_MANAGER_ALL_ACCESS,
        )?);
        let name = wide_null(SERVICE_NAME);
        let exists = match OpenServiceW(manager.0, PCWSTR(name.as_ptr()), SERVICE_QUERY_STATUS) {
            Ok(handle) => {
                let _ = CloseServiceHandle(handle);
                true
            }
            Err(_) => false,
        };
        Ok(exists)
    }
}

#[cfg(target_os = "windows")]
fn register_windows_service(binary: &Path) -> Result<()> {
    let command = format_service_command(binary)?;
    let name = wide_null(SERVICE_NAME);
    let display_name = wide_null(SERVICE_DISPLAY_NAME);
    let binary_command = wide_null(&command);
    let mut description_text = wide_null(SERVICE_DESCRIPTION);

    unsafe {
        let manager = OwnedServiceHandle(OpenSCManagerW(
            PCWSTR::null(),
            PCWSTR::null(),
            SC_MANAGER_ALL_ACCESS,
        )?);
        let service = OwnedServiceHandle(CreateServiceW(
            manager.0,
            PCWSTR(name.as_ptr()),
            PCWSTR(display_name.as_ptr()),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            PCWSTR(binary_command.as_ptr()),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )?);

        let description = SERVICE_DESCRIPTIONW {
            lpDescription: PWSTR(description_text.as_mut_ptr()),
        };
        let _ = ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_DESCRIPTION,
            Some((&raw const description).cast::<c_void>()),
        );

        let mut actions = [
            SC_ACTION {
                Type: SC_ACTION_RESTART,
                Delay: 3_000,
            },
            SC_ACTION {
                Type: SC_ACTION_RESTART,
                Delay: 3_000,
            },
            SC_ACTION {
                Type: SC_ACTION_RESTART,
                Delay: 5_000,
            },
        ];
        let failure_actions = SERVICE_FAILURE_ACTIONSW {
            dwResetPeriod: 86_400,
            lpRebootMsg: PWSTR::null(),
            lpCommand: PWSTR::null(),
            cActions: u32::try_from(actions.len())?,
            lpsaActions: actions.as_mut_ptr(),
        };
        let _ = ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            Some((&raw const failure_actions).cast::<c_void>()),
        );
        Ok(())
    }
}

#[cfg(target_os = "windows")]
pub fn install(config_path: &Path) -> Result<()> {
    require_administrator()?;
    let config = super::host_config::load(config_path)?;
    let identity = super::identity::load(&config.identity_path)?;
    if config.authorized_clients.is_empty() {
        return Err("authorize a client before installing console access".into());
    }
    let binary_destination = console_binary_path()?;
    let binary_dir = binary_destination
        .parent()
        .ok_or("console binary path has no parent directory")?;
    let config_dir = console_config_dir()?;
    if config_dir.exists() || service_exists()? {
        return Err(
            "Windows console installation already exists; preserve its identity and use the documented update procedure"
                .into(),
        );
    }

    fs::create_dir_all(binary_dir)?;
    apply_admin_system_acl(binary_dir)?;
    fs::create_dir_all(&config_dir)?;
    apply_admin_system_acl(&config_dir)?;

    let source = std::env::current_exe()?.canonicalize()?;
    fs::copy(&source, &binary_destination)?;
    apply_admin_system_acl(&binary_destination)?;

    let config_contents = render_console_config(&config)?;
    write_protected_file(
        &config_dir.join("host.key"),
        super::identity::encode_key(identity.private_key()).as_bytes(),
    )?;
    write_protected_file(&config_dir.join("host.conf"), config_contents.as_bytes())?;

    register_windows_service(&binary_destination)?;
    enable_service_sas_policy()?;

    println!(
        "Installed Windows console service '{SERVICE_NAME}' with the existing identity and authorized clients."
    );
    println!("installed_binary: {}", binary_destination.display());
    println!("installed_config: {}", config_dir.join("host.conf").display());
    println!("Stop and disable the old per-user task so it does not compete for the same port:");
    println!("  schtasks /End /TN AscryHost");
    println!("  schtasks /Change /TN AscryHost /Disable");
    println!("Then start the console service:");
    println!("  sc start {SERVICE_NAME}");
    Ok(())
}

#[cfg(target_os = "windows")]
struct ServiceControl {
    status_handle: SERVICE_STATUS_HANDLE,
    stop_event: HANDLE,
    wake_event: HANDLE,
}

#[cfg(target_os = "windows")]
// SAFETY: Windows HANDLE values are kernel object handles safe to signal from the SCM callback thread.
unsafe impl Send for ServiceControl {}
#[cfg(target_os = "windows")]
unsafe impl Sync for ServiceControl {}

#[cfg(target_os = "windows")]
static SERVICE_CONTROL: OnceLock<Mutex<Option<ServiceControl>>> = OnceLock::new();

#[cfg(target_os = "windows")]
pub fn supervise() -> Result<()> {
    let mut name = wide_null(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(name.as_mut_ptr()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    unsafe {
        StartServiceCtrlDispatcherW(table.as_ptr()).map_err(|error| {
            format!(
                "supervise-console must be started by the Windows Service Control Manager (sc start {SERVICE_NAME}): {error}"
            )
            .into()
        })
    }
}

#[cfg(target_os = "windows")]
unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    let service_name = wide_null(SERVICE_NAME);
    let Ok(status_handle) = (unsafe {
        RegisterServiceCtrlHandlerExW(
            PCWSTR(service_name.as_ptr()),
            Some(service_control_handler),
            None,
        )
    }) else {
        return;
    };

    report_service_status(status_handle, SERVICE_START_PENDING, 0, NO_ERROR.0);

    let Ok(stop_event) = (unsafe { CreateEventW(None, true, false, PCWSTR::null()) }) else {
        report_service_status(status_handle, SERVICE_STOPPED, 0, 1);
        return;
    };
    let stop_guard = OwnedHandle(stop_event);

    let Ok(wake_event) = (unsafe { CreateEventW(None, false, false, PCWSTR::null()) }) else {
        report_service_status(status_handle, SERVICE_STOPPED, 0, 1);
        return;
    };
    let wake_guard = OwnedHandle(wake_event);

    let slot = SERVICE_CONTROL.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(ServiceControl {
            status_handle,
            stop_event: stop_guard.0,
            wake_event: wake_guard.0,
        });
    }

    report_service_status(
        status_handle,
        SERVICE_RUNNING,
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_SESSIONCHANGE,
        NO_ERROR.0,
    );

    let exit_code = match run_supervisor_loop(stop_guard.0, wake_guard.0) {
        Ok(()) => NO_ERROR.0,
        Err(_) => 1,
    };

    if let Ok(mut guard) = slot.lock() {
        *guard = None;
    }
    report_service_status(status_handle, SERVICE_STOPPED, 0, exit_code);
}

#[cfg(target_os = "windows")]
unsafe extern "system" fn service_control_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut c_void,
    _context: *mut c_void,
) -> u32 {
    let Some(slot) = SERVICE_CONTROL.get() else {
        return NO_ERROR.0;
    };
    let Ok(guard) = slot.lock() else {
        return NO_ERROR.0;
    };
    let Some(state) = guard.as_ref() else {
        return NO_ERROR.0;
    };
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            report_service_status(state.status_handle, SERVICE_STOP_PENDING, 0, NO_ERROR.0);
            unsafe {
                let _ = SetEvent(state.stop_event);
            }
            NO_ERROR.0
        }
        SERVICE_CONTROL_SESSIONCHANGE => {
            unsafe {
                let _ = SetEvent(state.wake_event);
            }
            NO_ERROR.0
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR.0,
        _ => ERROR_CALL_NOT_IMPLEMENTED.0,
    }
}

#[cfg(target_os = "windows")]
fn report_service_status(
    handle: SERVICE_STATUS_HANDLE,
    current_state: SERVICE_STATUS_CURRENT_STATE,
    controls_accepted: u32,
    exit_code: u32,
) {
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: current_state,
        dwControlsAccepted: controls_accepted,
        dwWin32ExitCode: exit_code,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: if current_state == SERVICE_START_PENDING
            || current_state == SERVICE_STOP_PENDING
        {
            5_000
        } else {
            0
        },
    };
    unsafe {
        let _ = SetServiceStatus(handle, &raw const status);
    }
}

#[cfg(target_os = "windows")]
struct Worker {
    process: OwnedHandle,
    stdin_write: Option<OwnedHandle>,
}

#[cfg(target_os = "windows")]
impl Worker {
    fn has_exited(&self) -> bool {
        unsafe { WaitForSingleObject(self.process.0, 0) != WAIT_TIMEOUT }
    }
}

#[cfg(target_os = "windows")]
impl Drop for Worker {
    fn drop(&mut self) {
        // Closing the lifetime pipe triggers EOF in the worker's stdin watcher so
        // it shuts down its client socket and releases held input cleanly before exiting.
        drop(self.stdin_write.take());
        unsafe {
            if WaitForSingleObject(self.process.0, 3_000) == WAIT_TIMEOUT {
                let _ = TerminateProcess(self.process.0, 1);
                let _ = WaitForSingleObject(self.process.0, 2_000);
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn run_supervisor_loop(stop_event: HANDLE, wake_event: HANDLE) -> Result<()> {
    let binary = console_binary_path()?;
    let config = console_config_dir()?.join("host.conf");
    let mut current_session: Option<u32> = None;
    let mut worker: Option<Worker> = None;

    loop {
        let selected = select_console_session(unsafe { WTSGetActiveConsoleSessionId() });
        let exited = worker.as_ref().is_some_and(Worker::has_exited);
        if selected != current_session || exited {
            drop(worker.take());
            current_session = None;
            if let Some(session_id) = selected
                && let Ok(spawned) = spawn_session_worker(session_id, &binary, &config)
            {
                worker = Some(spawned);
                current_session = Some(session_id);
            }
        }

        let wait_ms = if exited { 1_000 } else { 250 };
        let wait_handles = [stop_event, wake_event];
        let signaled = unsafe { WaitForMultipleObjects(&wait_handles, false, wait_ms) };
        if signaled == WAIT_OBJECT_0 {
            drop(worker.take());
            return Ok(());
        }
    }
}

#[cfg(target_os = "windows")]
fn open_inheritable_nul() -> Result<OwnedHandle> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>())?,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: BOOL(1),
    };
    let handle = unsafe {
        CreateFileW(
            w!("NUL"),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            Some(&raw const attributes),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )?
    };
    Ok(OwnedHandle(handle))
}

#[cfg(target_os = "windows")]
fn spawn_session_worker(session_id: u32, binary: &Path, config: &Path) -> Result<Worker> {
    let mut command_line = wide_null(&format_worker_command(binary, config)?);
    let application = wide_path(binary);
    let mut desktop = wide_null(r"winsta0\default");

    unsafe {
        let mut current_token = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE
                | TOKEN_QUERY
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ASSIGN_PRIMARY
                | TOKEN_ADJUST_SESSIONID,
            &raw mut current_token,
        )?;
        let current_token = OwnedHandle(current_token);

        let mut session_token = HANDLE::default();
        DuplicateTokenEx(
            current_token.0,
            windows::Win32::Security::TOKEN_ACCESS_MASK(MAXIMUM_ALLOWED),
            None,
            SecurityIdentification,
            TokenPrimary,
            &raw mut session_token,
        )?;
        let session_token = OwnedHandle(session_token);

        SetTokenInformation(
            session_token.0,
            TokenSessionId,
            (&raw const session_id).cast::<c_void>(),
            u32::try_from(std::mem::size_of::<u32>())?,
        )?;

        let mut pipe_read = HANDLE::default();
        let mut pipe_write = HANDLE::default();
        CreatePipe(&raw mut pipe_read, &raw mut pipe_write, None, 0)?;
        let pipe_read = OwnedHandle(pipe_read);
        let pipe_write = OwnedHandle(pipe_write);
        SetHandleInformation(pipe_read.0, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)?;

        let nul_out = open_inheritable_nul()?;
        let nul_err = open_inheritable_nul()?;

        let startup_info = STARTUPINFOW {
            cb: u32::try_from(std::mem::size_of::<STARTUPINFOW>())?,
            lpDesktop: PWSTR(desktop.as_mut_ptr()),
            dwFlags: STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW,
            wShowWindow: u16::try_from(SW_HIDE.0)?,
            hStdInput: pipe_read.0,
            hStdOutput: nul_out.0,
            hStdError: nul_err.0,
            ..STARTUPINFOW::default()
        };
        let mut process_info = PROCESS_INFORMATION::default();
        CreateProcessAsUserW(
            Some(session_token.0),
            PCWSTR(application.as_ptr()),
            Some(PWSTR(command_line.as_mut_ptr())),
            None,
            None,
            true,
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            None,
            PCWSTR::null(),
            &raw const startup_info,
            &raw mut process_info,
        )?;
        let _ = CloseHandle(process_info.hThread);
        Ok(Worker {
            process: OwnedHandle(process_info.hProcess),
            stdin_write: Some(pipe_write),
        })
    }
}

// The supervisor owns this process's lifetime through stdin, including when the
// service stops or the active console session switches.
#[cfg(target_os = "windows")]
#[derive(Default)]
struct Lifetime {
    stopped: bool,
    socket: Option<TcpStream>,
}

#[cfg(target_os = "windows")]
static LIFETIME: OnceLock<Mutex<Lifetime>> = OnceLock::new();

#[cfg(target_os = "windows")]
pub fn session(config: &Path) -> Result<()> {
    LIFETIME
        .set(Mutex::new(Lifetime::default()))
        .map_err(|_| "console lifetime already initialized")?;
    std::thread::spawn(|| {
        let mut byte = [0];
        let _ = std::io::stdin().read(&mut byte);
        let mut lifetime = LIFETIME
            .get()
            .expect("initialized lifetime")
            .lock()
            .expect("lifetime lock");
        lifetime.stopped = true;
        if let Some(socket) = &lifetime.socket {
            let _ = socket.shutdown(Shutdown::Both);
        }
    });
    super::serve_config(config)
}

#[cfg(target_os = "windows")]
pub fn supervised() -> bool {
    LIFETIME.get().is_some()
}

#[cfg(target_os = "windows")]
pub fn stopping() -> bool {
    LIFETIME
        .get()
        .is_some_and(|state| state.lock().expect("lifetime lock").stopped)
}

#[cfg(target_os = "windows")]
pub fn track_socket(socket: Option<&TcpStream>) -> std::io::Result<()> {
    if let Some(state) = LIFETIME.get() {
        let mut state = state.lock().expect("lifetime lock");
        state.socket = socket.map(TcpStream::try_clone).transpose()?;
        if state.stopped {
            if let Some(socket) = &state.socket {
                socket.shutdown(Shutdown::Both)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        INVALID_SESSION_ID, format_service_command, format_worker_command, render_console_config,
        select_console_session, updated_sas_policy,
    };

    #[test]
    fn only_non_zero_active_console_sessions_are_selected() {
        assert_eq!(select_console_session(0), None);
        assert_eq!(select_console_session(INVALID_SESSION_ID), None);
        assert_eq!(select_console_session(1), Some(1));
        assert_eq!(select_console_session(2), Some(2));
    }

    #[test]
    fn sas_policy_enables_services_and_preserves_ease_of_access() {
        assert_eq!(updated_sas_policy(None), 1);
        assert_eq!(updated_sas_policy(Some(0)), 1);
        assert_eq!(updated_sas_policy(Some(1)), 1);
        assert_eq!(updated_sas_policy(Some(2)), 3);
        assert_eq!(updated_sas_policy(Some(3)), 3);
    }

    #[test]
    fn console_commands_strip_extended_prefix_and_reject_quotes() {
        let service = format_service_command(Path::new(
            r"\\?\C:\Program Files\Ascry\console\ascry.exe",
        ))
        .unwrap();
        assert_eq!(
            service,
            "\"C:\\Program Files\\Ascry\\console\\ascry.exe\" supervise-console"
        );

        let worker = format_worker_command(
            Path::new(r"C:\Program Files\Ascry\console\ascry.exe"),
            Path::new(r"C:\ProgramData\Ascry\console\host.conf"),
        )
        .unwrap();
        assert_eq!(
            worker,
            "\"C:\\Program Files\\Ascry\\console\\ascry.exe\" serve-console-session \"C:\\ProgramData\\Ascry\\console\\host.conf\""
        );

        assert!(format_service_command(Path::new("C:\\Bad\"Path\\ascry.exe")).is_err());
    }

    #[test]
    fn renders_console_config_preserving_authorization_and_media() {
        let config = crate::host_config::HostConfig {
            identity_path: PathBuf::from(r"C:\Users\owner\host.key"),
            log_path: Some(PathBuf::from(r"C:\Users\owner\host.log")),
            authorized_clients: vec![crate::host_config::AuthorizedClient {
                name: "macbook".into(),
                key: [0xab; 32],
            }],
            bind_address: "0.0.0.0:4949".into(),
            target_fps: 60,
            display: None,
            media_mode: ascry_protocol::MediaMode::H264,
            startup_capture_conversion_frames: None,
        };
        let rendered = render_console_config(&config).unwrap();
        assert!(rendered.contains("identity = host.key\n"));
        assert!(rendered.contains("log = host.log\n"));
        assert!(rendered.contains("bind = 0.0.0.0:4949\n"));
        assert!(rendered.contains("target_fps = 60\n"));
        assert!(rendered.contains("media = h264\n"));
        assert!(rendered.contains(&format!("authorized_client = macbook {}\n", "ab".repeat(32))));
    }
}
