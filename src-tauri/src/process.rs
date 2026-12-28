//! Child processes use argument arrays and their own process groups. No shell for user input.
use crate::{Fault, shorten};
use anyhow::{Context, Result, bail, ensure};
use std::{
    env,
    ffi::{OsStr, OsString},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);
impl Cancel {
    pub fn stop(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub fn stopped(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    pub fn check(&self) -> Result<()> {
        if self.stopped() {
            bail!(Fault::Stopped)
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct Tools {
    pub data: PathBuf,
    path: OsString,
}

#[cfg(target_os = "linux")]
fn app_dir() -> Option<PathBuf> {
    env::var_os("APPDIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

#[cfg(target_os = "linux")]
fn host_paths(root: &Path, paths: &OsStr) -> OsString {
    let paths = env::split_paths(paths).filter(|p| p.is_absolute() && !p.starts_with(root));
    env::join_paths(paths).unwrap_or_default()
}

// AppRun prepends its private libraries and sets PYTHONHOME even without bundling Python.
// Only the desktop needs those paths. Git, agents and the browser use the host runtime.
#[cfg(target_os = "linux")]
fn host_environment(cmd: &mut Command, root: &Path) {
    cmd.env_remove("APPDIR").env_remove("APPIMAGE");
    for name in [
        "PATH",
        "LD_LIBRARY_PATH",
        "PYTHONHOME",
        "PYTHONPATH",
        "PERLLIB",
        "QT_PLUGIN_PATH",
        "GTK_DATA_PREFIX",
        "GTK_EXE_PREFIX",
        "GTK_PATH",
        "GTK_IM_MODULE_FILE",
        "GDK_PIXBUF_MODULE_FILE",
        "GSETTINGS_SCHEMA_DIR",
        "GI_TYPELIB_PATH",
        "GIO_MODULE_DIR",
        "GST_PLUGIN_SYSTEM_PATH",
        "GST_PLUGIN_SYSTEM_PATH_1_0",
        "XDG_DATA_DIRS",
    ] {
        let Some(value) = env::var_os(name) else {
            continue;
        };
        if env::split_paths(&value).any(|p| p.starts_with(root)) {
            let host = host_paths(root, &value);
            if host.is_empty() {
                cmd.env_remove(name);
            } else {
                cmd.env(name, host);
            }
        }
    }
}

pub fn open_link(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    if let Some(root) = app_dir() {
        for mut cmd in open::commands(url) {
            host_environment(&mut cmd, &root);
            if let Ok(mut child) = cmd
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                thread::spawn(move || child.wait());
                return Ok(());
            }
        }
        return Err(std::io::Error::other("Could not start the default browser"));
    }
    open::that_detached(url)
}

fn executable(p: &Path) -> bool {
    let Ok(m) = p.metadata() else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if m.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    m.is_file() && p.is_absolute()
}
impl Tools {
    pub fn new(data: &Path) -> Self {
        let home = env::home_dir().unwrap_or_default();
        let mut paths: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .filter(|p| p.is_absolute())
            .collect();
        #[cfg(target_os = "linux")]
        if let Some(dir) = app_dir() {
            paths.retain(|p| !p.starts_with(&dir));
        }
        for dir in [
            home.join(".local/bin"),
            home.join(".opencode/bin"),
            home.join(".bun/bin"),
            data.join("tools/node_modules/.bin"),
        ] {
            paths.push(dir);
        }
        #[cfg(not(windows))]
        paths.extend(
            [
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/home/linuxbrew/.linuxbrew/bin",
                "/usr/bin",
                "/bin",
            ]
            .map(PathBuf::from),
        );
        #[cfg(windows)]
        {
            let programs = PathBuf::from(
                env::var_os("ProgramFiles").unwrap_or_else(|| "C:\\Program Files".into()),
            );
            paths.extend([programs.join("GitHub CLI"), programs.join("Git/cmd")]);
            if let Some(app) = env::var_os("APPDATA") {
                paths.push(PathBuf::from(app).join("npm"));
            }
        }
        Self {
            data: data.to_owned(),
            path: env::join_paths(paths).unwrap_or_default(),
        }
    }
    pub fn find(&self, name: &str) -> Option<PathBuf> {
        if let Some(path) = env::var_os(format!("TAKTGEBER_{}", name.to_ascii_uppercase())) {
            let p = PathBuf::from(path);
            return executable(&p).then_some(p);
        }
        for dir in env::split_paths(&self.path).filter(|p| p.is_absolute()) {
            for ext in if cfg!(windows) {
                &[".exe", ".cmd", ".bat"][..]
            } else {
                &[""]
            } {
                let p = dir.join(format!("{name}{ext}"));
                if executable(&p) {
                    return Some(p);
                }
            }
        }
        if name == "opencode" {
            return [
                PathBuf::from("/Applications/OpenCode.app/Contents/Resources/opencode-cli"),
                env::home_dir()
                    .unwrap_or_default()
                    .join("Applications/OpenCode.app/Contents/Resources/opencode-cli"),
                PathBuf::from("/opt/OpenCode/resources/opencode-cli"),
                PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default())
                    .join("Programs/OpenCode/resources/opencode-cli.exe"),
            ]
            .into_iter()
            .find(|p| executable(p));
        }
        None
    }
    pub fn command(&self, name: &str) -> Result<Command> {
        let mut cmd = Command::new(
            self.find(name)
                .with_context(|| format!("{name} is not installed"))?,
        );
        #[cfg(target_os = "linux")]
        if let Some(dir) = app_dir() {
            host_environment(&mut cmd, &dir);
        }
        cmd.env("PATH", &self.path).env("GIT_TERMINAL_PROMPT", "0");
        Ok(cmd)
    }
}

#[cfg(unix)]
fn kill_group(pid: u32) {
    if pid > 1 && pid <= i32::MAX as u32 {
        // Every child is spawned as the leader of a fresh process group.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
}
#[cfg(windows)]
fn kill_group(pid: u32) {
    use std::os::windows::process::CommandExt;
    if pid > 1 {
        let path = PathBuf::from(env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
            .join("System32/taskkill.exe");
        let _ = Command::new(path)
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(0x08000000)
            .output();
    }
}

/// Closing the last job handle also ends the agent tree if the desktop process crashes.
#[cfg(windows)]
fn agent_job(child: &Child) -> std::io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::*;
    // The unnamed job handle is owned here and is never inherited by the child.
    unsafe {
        let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if raw.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(raw);
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            size_of_val(&info) as u32,
        ) == 0
            || AssignProcessToJobObject(raw, child.as_raw_handle()) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }
}

// The job handle has already been closed by Windows.
#[cfg(windows)]
pub fn recover(_pid: u32, _dir: &Path) {}

/// Never act on a stale PID alone. A recognized command must also belong to the recorded workspace.
#[cfg(unix)]
pub fn recover(pid: u32, dir: &Path) {
    if pid <= 1 || !dir.is_dir() {
        return;
    }
    let cmd = exec(
        Command::new("ps").args(["-p", &pid.to_string(), "-o", "command="]),
        "",
        10,
    )
    .unwrap_or_default();
    let ours = [
        "--restricted --safe-mode",
        "--title Archangel Protocol",
        "mcp_servers.taktgeber=",
    ]
    .iter()
    .any(|m| cmd.contains(m));
    if !ours {
        return;
    }
    #[cfg(target_os = "macos")]
    let cwd = exec(
        Command::new("/usr/sbin/lsof").args(["-a", "-d", "cwd", "-p", &pid.to_string(), "-Fn"]),
        "",
        10,
    )
    .ok()
    .and_then(|s| {
        s.lines()
            .find_map(|s| s.strip_prefix('n').map(PathBuf::from))
    });
    #[cfg(not(target_os = "macos"))]
    let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).ok();
    if cwd.is_some_and(|p| {
        p.canonicalize()
            .is_ok_and(|c| Some(c) == dir.canonicalize().ok())
    }) {
        kill_group(pid);
    }
}

pub struct Deadline {
    pub hard: Duration,
    pub idle: Option<Duration>,
}
impl Deadline {
    pub fn seconds(secs: u64) -> Self {
        Self {
            hard: Duration::from_secs(secs),
            idle: None,
        }
    }
    fn check(&self, clock: &Clock, heard: bool, name: &str) -> Result<()> {
        if clock.elapsed >= self.hard {
            if self.idle.is_some() {
                bail!(Fault::Agent(format!(
                    "Time limit of {} min reached",
                    self.hard.as_secs() / 60
                )));
            }
            bail!("{name}: no response after {} s", self.hard.as_secs());
        }
        if let Some(idle) = self.idle
            && clock.quiet >= idle
        {
            if heard {
                bail!(Fault::Agent(format!(
                    "No activity for {} min",
                    idle.as_secs() / 60
                )));
            }
            bail!("Model has not responded for {} min", idle.as_secs() / 60);
        }
        Ok(())
    }
}
#[derive(Default)]
struct Clock {
    elapsed: Duration,
    quiet: Duration,
}
impl Clock {
    fn tick(&mut self, delta: Duration, output: bool) {
        if delta < Duration::from_secs(30) {
            self.elapsed += delta;
            self.quiet += delta;
        }
        if output {
            self.quiet = Duration::ZERO;
        }
    }
}
pub enum Event<'a> {
    Started(u32),
    Output(&'a [u8]),
}
pub struct Exit {
    pub code: i32,
    pub error: String,
}

/// Bound the reader queues so a verbose child cannot exhaust host memory.
fn streams(child: &mut Child, input: &str) -> mpsc::Receiver<(usize, std::io::Result<Vec<u8>>)> {
    let mut stdin = child.stdin.take().unwrap();
    let input = input.as_bytes().to_vec();
    thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let (tx, rx) = mpsc::sync_channel(16);
    let pipes: [Box<dyn Read + Send>; 2] = [
        Box::new(child.stdout.take().unwrap()),
        Box::new(child.stderr.take().unwrap()),
    ];
    for (n, mut pipe) in pipes.into_iter().enumerate() {
        let tx = tx.clone();
        thread::spawn(move || {
            let mut chunk = [0; 32 * 1024];
            loop {
                let data = match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(len) => Ok(chunk[..len].to_vec()),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        let _ = tx.send((n, Err(e)));
                        break;
                    }
                };
                if tx.send((n, data)).is_err() {
                    break;
                }
            }
        });
    }
    rx
}

pub fn supervise(
    cmd: &mut Command,
    input: &str,
    deadline: Deadline,
    cancel: &Cancel,
    visit: impl FnMut(Event) -> Result<()>,
) -> Result<Exit> {
    cancel.check()?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let name = Path::new(cmd.get_program())
        .file_name()
        .unwrap_or(OsStr::new("process"))
        .to_string_lossy()
        .into_owned();
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("Could not start {name}"))?;
    let pid = child.id();
    #[cfg(windows)]
    let _job = if deadline.idle.is_some() {
        match agent_job(&child) {
            Ok(job) => Some(job),
            Err(e) => {
                kill_group(pid);
                let _ = child.kill();
                let _ = child.wait();
                return Err(e).context("Could not supervise the Windows agent process");
            }
        }
    } else {
        None
    };
    let result = monitor(&mut child, &name, input, deadline, cancel, visit);
    if result.is_err() {
        kill_group(pid);
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn monitor(
    child: &mut Child,
    name: &str,
    input: &str,
    deadline: Deadline,
    cancel: &Cancel,
    mut visit: impl FnMut(Event) -> Result<()>,
) -> Result<Exit> {
    let rx = streams(child, input);
    visit(Event::Started(child.id()))?;
    let mut clock = Clock::default();
    let mut prev = Instant::now();
    let mut err = Vec::new();
    let mut heard = false;
    loop {
        cancel.check()?;
        let mut output = false;
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok((0, bytes)) => {
                output = true;
                heard = true;
                visit(Event::Output(&bytes?))?;
            }
            Ok((_, bytes)) => {
                err.extend(bytes?);
                let extra = err.len().saturating_sub(4000);
                err.drain(..extra);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(status) = child.try_wait()? {
                    return Ok(Exit {
                        code: status.code().unwrap_or(-1),
                        error: String::from_utf8_lossy(&err)
                            .trim()
                            .lines()
                            .last()
                            .unwrap_or("")
                            .into(),
                    });
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        let time = Instant::now();
        clock.tick(time - prev, output);
        prev = time;
        deadline.check(&clock, heard, name)?;
    }
}

pub fn output(
    cmd: &mut Command,
    input: &str,
    seconds: u64,
    cancel: &Cancel,
    ok: &[i32],
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let exit = supervise(cmd, input, Deadline::seconds(seconds), cancel, |event| {
        if let Event::Output(bytes) = event {
            ensure!(
                out.len() + bytes.len() <= 128 * 1024 * 1024,
                "Command output exceeds 128 MB"
            );
            out.extend_from_slice(bytes);
        }
        Ok(())
    })?;
    if exit.code != 0 && !ok.contains(&exit.code) {
        let name = Path::new(cmd.get_program())
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        bail!(
            "{name}: {}",
            if exit.error.is_empty() {
                format!("Exit {}", exit.code)
            } else {
                shorten(&exit.error, 400)
            }
        );
    }
    Ok(out)
}
pub fn exec(cmd: &mut Command, input: &str, seconds: u64) -> Result<String> {
    Ok(
        String::from_utf8_lossy(&output(cmd, input, seconds, &Cancel::default(), &[])?)
            .into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(target_os = "linux")]
    fn appimage_paths_do_not_replace_host_runtimes() {
        let root = Path::new("/mnt/app");
        assert!(host_paths(root, OsStr::new("/mnt/app/usr/")).is_empty());
        assert_eq!(
            host_paths(
                root,
                OsStr::new("/mnt/app/lib:/mnt/app/usr/lib:/mnt/apps:/usr/lib:")
            ),
            "/mnt/apps:/usr/lib"
        );
    }
    #[test]
    fn sleep_does_not_consume_deadline() {
        let mut c = Clock::default();
        c.tick(Duration::from_secs(2), false);
        c.tick(Duration::from_secs(8 * 3600), false);
        assert_eq!(c.quiet, Duration::from_secs(2));
        c.tick(Duration::from_secs(1), true);
        assert_eq!(c.quiet, Duration::ZERO);
        assert_eq!(c.elapsed, Duration::from_secs(3));
    }
    #[test]
    #[cfg(windows)]
    fn closing_job_stops_agent() -> Result<()> {
        let mut child = Command::new("cmd.exe")
            .args(["/d", "/c", "set /p value="])
            .stdin(Stdio::piped())
            .spawn()?;
        let job = agent_job(&child)?;
        assert!(child.try_wait()?.is_none());
        drop(job);
        assert!(!child.wait()?.success());
        Ok(())
    }
    #[test]
    #[cfg(unix)]
    fn idle_and_hard_limits() {
        for (command, agent) in [
            ("sleep 10", false),
            ("echo progress; sleep 10", true),
            ("while true; do echo a; sleep 0.1; done", true),
        ] {
            let start = Instant::now();
            let e = supervise(
                Command::new("sh").args(["-c", command]),
                "",
                Deadline {
                    hard: Duration::from_millis(450),
                    idle: Some(Duration::from_millis(250)),
                },
                &Cancel::default(),
                |_| Ok(()),
            )
            .err()
            .unwrap();
            assert_eq!(e.is::<Fault>(), agent);
            assert!(start.elapsed() < Duration::from_secs(3));
        }
    }
    #[test]
    #[cfg(unix)]
    fn streams_large_inputs_and_bounds_errors() -> Result<()> {
        let text = "a".repeat(1_000_000);
        assert_eq!(exec(&mut Command::new("cat"), &text, 3)?, text);
        let cancel = Cancel::default();
        cancel.stop();
        assert!(
            output(&mut Command::new("false"), "", 1, &cancel, &[])
                .unwrap_err()
                .is::<Fault>()
        );
        Ok(())
    }
}
