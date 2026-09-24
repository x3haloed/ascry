//! System-managed X11 console ownership. Only the supervisor runs as root;
//! the existing authenticated host runs as a dedicated unprivileged account.
use std::error::Error;
use std::fs::{self, OpenOptions};
use std::io::{Read as _, Write as _};
use std::net::{Shutdown, TcpStream};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const ACCOUNT: &str = "ascry-console";
const DIRECTORY: &str = "/etc/ascry-console";
const BINARY: &str = "/usr/local/libexec/ascry-console/ascry";
const RUNTIME: &str = "/run/ascry-console";
const UNIT: &str = "/etc/systemd/system/ascry-console.service";
type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(PartialEq, Eq)]
struct Console {
    session: String,
    display: String,
    authority: Vec<u8>,
}

fn output(program: &str, arguments: &[&str]) -> Result<String> {
    let result = Command::new(program).args(arguments).output()?;
    if !result.status.success() {
        return Err(format!(
            "{program} failed: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        )
        .into());
    }
    Ok(String::from_utf8(result.stdout)?.trim().to_owned())
}

fn property<'a>(properties: &'a str, key: &str) -> Option<&'a str> {
    properties.lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        (name == key).then_some(value)
    })
}

fn local_display(display: &str) -> bool {
    display.strip_prefix(':').is_some_and(|number| {
        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
    })
}

fn session_display(properties: &str) -> Result<&str> {
    if property(properties, "Active") != Some("yes")
        || property(properties, "Seat") != Some("seat0")
        || property(properties, "Type") != Some("x11")
    {
        return Err(
            "active seat0 session is unavailable or is not X11 (Wayland is not supported)".into(),
        );
    }
    property(properties, "Display")
        .filter(|display| local_display(display))
        .ok_or_else(|| "active session has no local X11 display".into())
}

// Reject writable ancestors as well as files, so a local user cannot replace
// credentials or a root-executed binary between supervisor iterations.
fn trusted_path(path: &Path) -> Result<PathBuf> {
    let canonical = path.canonicalize()?;
    for ancestor in canonical.ancestors() {
        let metadata = fs::metadata(ancestor)?;
        if metadata.uid() != 0 || metadata.mode() & 0o022 != 0 {
            return Err(format!(
                "not a root-owned, write-protected path: {}",
                ancestor.display()
            )
            .into());
        }
    }
    Ok(canonical)
}

fn xorg_authority(arguments: &[&str], display: &str) -> Option<PathBuf> {
    if !arguments.contains(&display) {
        return None;
    }
    arguments.windows(2).find_map(|pair| {
        (pair[0] == "-auth" && Path::new(pair[1]).is_absolute()).then(|| PathBuf::from(pair[1]))
    })
}

fn active_console() -> Result<Console> {
    let seat = output(
        "/usr/bin/loginctl",
        &["show-seat", "seat0", "-p", "ActiveSession"],
    )?;
    let session = property(&seat, "ActiveSession")
        .filter(|session| !session.is_empty() && session.bytes().all(|b| b.is_ascii_alphanumeric()))
        .ok_or("seat0 has no active session")?;
    let properties = output(
        "/usr/bin/loginctl",
        &[
            "show-session",
            session,
            "-p",
            "Display",
            "-p",
            "Type",
            "-p",
            "Active",
            "-p",
            "Seat",
        ],
    )?;
    let display = session_display(&properties)?;
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        if !entry
            .file_name()
            .to_string_lossy()
            .bytes()
            .all(|b| b.is_ascii_digit())
        {
            continue;
        }
        let process = entry.path();
        let Ok(executable) = fs::read_link(process.join("exe")) else {
            continue;
        };
        if executable.file_name().is_none_or(|name| name != "Xorg")
            || fs::metadata(&process)?.uid() != 0
        {
            continue;
        }
        trusted_path(&executable)?;
        let Ok(bytes) = fs::read(process.join("cmdline")) else {
            continue;
        };
        let arguments = std::str::from_utf8(&bytes)?.split('\0').collect::<Vec<_>>();
        if let Some(authority) = xorg_authority(&arguments, display) {
            let authority = trusted_path(&authority)?;
            let mut bytes = Vec::new();
            fs::File::open(authority)?
                .take(65_537)
                .read_to_end(&mut bytes)?;
            if bytes.is_empty() || bytes.len() > 65_536 {
                return Err("X11 authority file is empty or exceeds 64 KiB".into());
            }
            return Ok(Console {
                session: session.to_owned(),
                display: display.to_owned(),
                authority: bytes,
            });
        }
    }
    Err("no root-owned Xorg server matches the active console".into())
}

fn account_id(flag: &str) -> Result<u32> {
    let id = output("/usr/bin/id", &[flag, ACCOUNT])?.parse()?;
    if id == 0 {
        return Err("console worker must not run as root".into());
    }
    Ok(id)
}

fn validate_account() -> Result<()> {
    let entry = output("/usr/bin/getent", &["passwd", ACCOUNT])?;
    let fields: Vec<_> = entry.split(':').collect();
    if fields.len() != 7 || fields[5] != "/nonexistent" || fields[6] != "/usr/sbin/nologin" {
        return Err("ascry-console must be a dedicated account with /nonexistent home and /usr/sbin/nologin shell".into());
    }
    account_id("-u")?;
    account_id("-g")?;
    Ok(())
}

fn require_root() -> Result<()> {
    if output("/usr/bin/id", &["-u"])? != "0" {
        return Err(
            "system console installation/supervision requires administrator privileges".into(),
        );
    }
    Ok(())
}

fn write_private(path: &Path, bytes: &[u8], group: u32) -> Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    std::os::unix::fs::chown(&temporary, Some(0), Some(group))?;
    fs::set_permissions(&temporary, fs::Permissions::from_mode(0o640))?;
    fs::rename(temporary, path)?;
    Ok(())
}

fn protected_directory(path: &str, group: u32) -> Result<()> {
    fs::create_dir_all(path)?;
    trusted_path(Path::new(path))?;
    std::os::unix::fs::chown(path, Some(0), Some(group))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o750))?;
    Ok(())
}

pub fn install(config_path: &Path) -> Result<()> {
    require_root()?;
    let config = super::host_config::load(config_path)?;
    let identity = super::identity::load(&config.identity_path)?;
    let media = match config.media_mode {
        ascry_protocol::MediaMode::AdaptiveQoi => "adaptive-qoi",
        ascry_protocol::MediaMode::H264 => "h264",
        _ => return Err("unsupported console media mode".into()),
    };
    if config.authorized_clients.is_empty() {
        return Err("authorize a client before installing console access".into());
    }
    // Installation is explicit and refuses to overwrite a deployed identity.
    if Path::new(UNIT).exists() || Path::new(DIRECTORY).exists() {
        return Err("console installation already exists; preserve its identity and use the documented update procedure".into());
    }
    if !Command::new("/usr/bin/id")
        .arg(ACCOUNT)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?
        .success()
    {
        output(
            "/usr/sbin/useradd",
            &[
                "--system",
                "--user-group",
                "--no-create-home",
                "--home-dir",
                "/nonexistent",
                "--shell",
                "/usr/sbin/nologin",
                ACCOUNT,
            ],
        )?;
    }
    validate_account()?;
    let group = account_id("-g")?;
    protected_directory(DIRECTORY, group)?;
    protected_directory("/usr/local/libexec/ascry-console", 0)?;
    fs::set_permissions(
        "/usr/local/libexec/ascry-console",
        fs::Permissions::from_mode(0o755),
    )?;
    let source = std::env::current_exe()?.canonicalize()?;
    fs::copy(source, BINARY)?;
    fs::set_permissions(BINARY, fs::Permissions::from_mode(0o755))?;
    write_private(
        &Path::new(DIRECTORY).join("host.key"),
        super::identity::encode_key(identity.private_key()).as_bytes(),
        group,
    )?;
    let mut contents = format!(
        "identity = host.key\nbind = {}\ntarget_fps = {}\nmedia = {media}\n",
        config.bind_address, config.target_fps
    );
    for client in config.authorized_clients {
        use std::fmt::Write as _;
        writeln!(
            contents,
            "authorized_client = {} {}",
            client.name,
            super::identity::encode_key(&client.key)
        )?;
    }
    write_private(
        &Path::new(DIRECTORY).join("host.conf"),
        contents.as_bytes(),
        group,
    )?;
    write_private(Path::new(UNIT), UNIT_CONTENTS.as_bytes(), 0)?;
    println!("Installed system console host with the existing identity and authorized clients.");
    println!(
        "Stop the old per-user host, then run: systemctl daemon-reload && systemctl enable --now ascry-console.service"
    );
    Ok(())
}

const UNIT_CONTENTS: &str = "[Unit]\nDescription=Ascry physical console supervisor\nAfter=systemd-logind.service display-manager.service network.target\nWants=systemd-logind.service\n\n[Service]\nType=simple\nExecStart=/usr/local/libexec/ascry-console/ascry supervise-console\nRestart=on-failure\nRestartSec=2\nRuntimeDirectory=ascry-console\nRuntimeDirectoryMode=0750\nKillMode=mixed\nTimeoutStopSec=5\nNoNewPrivileges=yes\nProtectSystem=strict\nProtectHome=read-only\nReadWritePaths=/run/ascry-console\nPrivateTmp=no\nRestrictAddressFamilies=AF_UNIX AF_INET AF_INET6\nUMask=0077\n\n[Install]\nWantedBy=graphical.target\n";

struct Worker(Child);
impl Drop for Worker {
    fn drop(&mut self) {
        // EOF closes the authenticated socket and lets input RAII release held
        // keys/buttons before switching X servers. Kill is a bounded fallback.
        drop(self.0.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if matches!(self.0.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn supervise() -> Result<()> {
    require_root()?;
    trusted_path(Path::new(BINARY))?;
    trusted_path(Path::new(DIRECTORY))?;
    validate_account()?;
    let uid = account_id("-u")?;
    let gid = account_id("-g")?;
    protected_directory(RUNTIME, gid)?;
    let mut current = None;
    let mut worker: Option<Worker> = None;
    let mut last_error = String::new();
    loop {
        let selected = match active_console() {
            Ok(console) => Some(console),
            Err(error) => {
                let message = error.to_string();
                if message != last_error {
                    eprintln!("Waiting for console: {message}");
                    last_error = message;
                }
                None
            }
        };
        let exited = worker
            .as_mut()
            .is_some_and(|worker| !matches!(worker.0.try_wait(), Ok(None)));
        if selected != current || exited {
            drop(worker.take());
            current = None;
            let _ = fs::remove_file(Path::new(RUNTIME).join("Xauthority"));
            if let Some(console) = selected {
                write_private(
                    &Path::new(RUNTIME).join("Xauthority"),
                    &console.authority,
                    gid,
                )?;
                // Recheck the seat after credential collection; do not launch
                // a new worker for a session that already became inactive.
                if active_console()? != console {
                    continue;
                }
                let child = Command::new("/usr/bin/setpriv")
                    .args([
                        "--reuid",
                        &uid.to_string(),
                        "--regid",
                        &gid.to_string(),
                        "--clear-groups",
                        "--no-new-privs",
                        BINARY,
                        "serve-console-session",
                        "/etc/ascry-console/host.conf",
                    ])
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("HOME", "/nonexistent")
                    .env("DISPLAY", &console.display)
                    .env("XAUTHORITY", "/run/ascry-console/Xauthority")
                    .stdin(Stdio::piped())
                    .spawn()?;
                println!(
                    "Console host attached to session {} display {}",
                    console.session, console.display
                );
                worker = Some(Worker(child));
                current = Some(console);
                last_error.clear();
            }
        }
        std::thread::sleep(Duration::from_millis(if exited { 1000 } else { 250 }));
    }
}

// The supervisor owns this process's lifetime through stdin, including when
// the supervisor itself is terminated. Socket shutdown preserves normal input
// cleanup and interrupts even an unauthenticated peer withholding its handshake.
#[derive(Default)]
struct Lifetime {
    stopped: bool,
    socket: Option<TcpStream>,
}
static LIFETIME: OnceLock<Mutex<Lifetime>> = OnceLock::new();

pub fn session(config: &Path) -> Result<()> {
    let display = std::env::var("DISPLAY")?;
    if !local_display(&display) {
        return Err("console worker requires a local display".into());
    }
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
    super::serve_config_on_display(config, Some(display))
}

pub fn supervised() -> bool {
    LIFETIME.get().is_some()
}
pub fn stopping() -> bool {
    LIFETIME
        .get()
        .is_some_and(|state| state.lock().expect("lifetime lock").stopped)
}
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
    use super::*;
    #[test]
    fn only_active_local_x11_console_is_selected() {
        let properties = "Display=:1\nActive=yes\nSeat=seat0\nType=x11\n";
        assert_eq!(session_display(properties).unwrap(), ":1");
        for (from, to) in [
            ("yes", "no"),
            ("seat0", "seat1"),
            ("x11", "wayland"),
            (":1", "host:1"),
            (":1", ":"),
        ] {
            assert!(session_display(&properties.replace(from, to)).is_err());
        }
    }
    #[test]
    fn authority_requires_exact_display_and_absolute_path() {
        let args = ["Xorg", ":1", "-auth", "/run/lightdm/root/:1", "vt8"];
        assert_eq!(
            xorg_authority(&args, ":1").unwrap(),
            Path::new("/run/lightdm/root/:1")
        );
        assert!(xorg_authority(&args, ":0").is_none());
        assert!(xorg_authority(&["Xorg", ":1", "-auth", "relative"], ":1").is_none());
    }
}
