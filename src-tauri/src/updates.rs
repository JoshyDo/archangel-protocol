//! Releases are discovered and downloaded through the user's gh account.
use crate::{
    budget::{Budget, Pool},
    private_dir,
    process::{Tools, exec},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const REPO: &str = "JoshyDo/archangel-protocol";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const INTERVAL: Duration = Duration::from_secs(6 * 3600);

struct Asset {
    name: String,
    version: String,
    digest: String,
}
fn version(tag: &str) -> Option<[u32; 3]> {
    let mut nums = tag.split('.');
    let mut parts = [0; 3];
    for n in &mut parts {
        let part = nums.next()?;
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *n = part.parse().ok()?;
    }
    nums.next().is_none().then_some(parts)
}
fn select(releases: &Value, current: &str, target: &str) -> Result<Option<Asset>> {
    let installed = version(current).context("Invalid installed version")?;
    let latest = releases
        .as_array()
        .context("Expected a release list")?
        .iter()
        .filter(|r| r["draft"] != true && r["prerelease"] != true)
        .filter_map(|r| {
            let tag = r["tag_name"].as_str()?.strip_prefix('v')?;
            Some((version(tag)?, tag, r))
        })
        .filter(|(v, _, _)| *v > installed)
        .max_by_key(|(v, _, _)| *v);
    let Some((_, tag, release)) = latest else {
        return Ok(None);
    };
    let name = format!("Archangel-Protocol-{tag}-{target}");
    let digest = release["assets"]
        .as_array()
        .and_then(|a| a.iter().find(|f| f["name"] == name))
        .and_then(|f| f["digest"].as_str())
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("Missing package or SHA-256 checksum")?;
    Ok(Some(Asset {
        name,
        version: tag.into(),
        digest: digest.to_ascii_lowercase(),
    }))
}
fn verify(path: &Path, asset: &Asset) -> Result<()> {
    let mut hash = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut hash)?;
    ensure!(
        format!("{:x}", hash.finalize()) == asset.digest,
        "Update checksum mismatch"
    );
    Ok(())
}
fn target() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok("mac-arm64.zip"),
        ("windows", "x86_64") => Ok("win-x64.exe"),
        ("linux", "x86_64") => Ok("linux-x86_64.AppImage"),
        _ => bail!("No update package available for this platform"),
    }
}

#[derive(Default)]
struct Status {
    auto: bool,
    busy: bool,
    text: String,
    ready: Option<(Asset, tempfile::TempDir)>,
    last: Option<Instant>,
}
impl Status {
    fn due(&self, manual: bool, packaged: bool) -> bool {
        if self.busy || self.ready.is_some() {
            return false;
        }
        manual || (packaged && self.auto && self.last.is_none_or(|t| t.elapsed() >= INTERVAL))
    }
}
pub struct Updates {
    tools: Tools,
    budget: Arc<Budget>,
    packaged: bool,
    flag: PathBuf,
    state: Mutex<Status>,
}
impl Updates {
    pub fn new(dir: &Path, budget: Arc<Budget>, packaged: bool) -> Arc<Self> {
        let flag = dir.join("auto-update");
        let state = Mutex::new(Status {
            auto: flag.exists(),
            ..Status::default()
        });
        Arc::new(Self {
            tools: Tools::new(dir),
            budget,
            packaged,
            flag,
            state,
        })
    }
    pub fn state(&self) -> Value {
        let s = self.state.lock().unwrap();
        json!({"auto":s.auto,"busy":s.busy,"version":VERSION,"text":s.text,
            "ready":s.ready.as_ref().map(|(a,_)|&a.version)})
    }
    pub fn enable(self: &Arc<Self>, on: bool) -> Result<()> {
        {
            let mut s = self.state.lock().unwrap();
            if on {
                fs::write(&self.flag, b"1")?;
            } else if self.flag.try_exists()? {
                fs::remove_file(&self.flag)?;
            }
            s.auto = on;
        }
        if on {
            self.check(true);
        }
        Ok(())
    }
    fn download(&self) -> Result<Option<(Asset, tempfile::TempDir)>> {
        let platform = target()?;
        let gh = || {
            let mut cmd = self.tools.command("gh")?;
            cmd.env("GH_HOST", "github.com")
                .env("GH_PROMPT_DISABLED", "1");
            Ok(cmd)
        };
        let list =
            self.budget
                .request(Pool::Rest, gh, &[&format!("repos/{REPO}/releases")], "", 30)?;
        let Some(asset) = select(&serde_json::from_str(&list)?, VERSION, platform)? else {
            return Ok(None);
        };
        ensure!(self.packaged, "Install the app to enable updates.");
        let updates = self.tools.data.join("updates");
        private_dir(&updates)?;
        let dir = tempfile::tempdir_in(updates)?;
        exec(
            gh()?
                .args([
                    "release",
                    "download",
                    &format!("v{}", asset.version),
                    "--repo",
                    REPO,
                    "--pattern",
                    &asset.name,
                    "--dir",
                ])
                .arg(dir.path()),
            "",
            300,
        )?;
        verify(&dir.path().join(&asset.name), &asset)?;
        Ok(Some((asset, dir)))
    }
    pub fn check(self: &Arc<Self>, manual: bool) {
        {
            let mut s = self.state.lock().unwrap();
            if !s.due(manual, self.packaged) {
                return;
            }
            s.last = Some(Instant::now());
            s.busy = true;
        }
        let this = self.clone();
        thread::spawn(move || {
            let result = this.download();
            let mut s = this.state.lock().unwrap();
            s.busy = false;
            s.text = match result {
                Ok(None) => "No newer version available.".into(),
                Ok(Some((asset, dir))) => {
                    let text =
                        format!("Version {} will be installed when you quit.", asset.version);
                    s.ready = Some((asset, dir));
                    text
                }
                Err(e) => format!("Update failed: {e}"),
            };
        });
    }
    pub fn install(&self) -> Result<()> {
        let Some((asset, dir)) = self.state.lock().unwrap().ready.take() else {
            return Ok(());
        };
        let path = dir.path().join(&asset.name);
        verify(&path, &asset)?;
        replace(&path, &asset)?;
        #[cfg(windows)]
        let _ = dir.keep(); // NSIS still needs the file while the old process exits.
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn replace(path: &Path, asset: &Asset) -> Result<()> {
    use std::process::Command;
    let exe = std::env::current_exe()?;
    let installed = exe
        .ancestors()
        .nth(3)
        .filter(|p| p.ends_with("Archangel Protocol.app"))
        .context("Run the installed app to update")?;
    let stage = tempfile::Builder::new()
        .prefix(".archangel-")
        .tempdir_in(installed.parent().unwrap())?;
    let next = stage.path().join("Archangel Protocol.app");
    exec(
        Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .arg(path)
            .arg(stage.path()),
        "",
        120,
    )?;
    ensure!(
        next.symlink_metadata()?.is_dir(),
        "Invalid application bundle"
    );
    exec(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&next),
        "",
        60,
    )?;
    for (field, expected) in [
        ("CFBundleShortVersionString", asset.version.as_str()),
        ("CFBundleIdentifier", "de.dorstdigital.archangel-protocol"),
    ] {
        let actual = exec(
            Command::new("/usr/bin/plutil")
                .args(["-extract", field, "raw"])
                .arg(next.join("Contents/Info.plist")),
            "",
            5,
        )?;
        ensure!(actual.trim() == expected, "Incorrect package {field}");
    }
    // Both bundles are on the same volume. A failed exchange leaves the installed app intact.
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let old = CString::new(installed.as_os_str().as_bytes())?;
    let new = CString::new(next.as_os_str().as_bytes())?;
    if unsafe { libc::renamex_np(old.as_ptr(), new.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}
#[cfg(target_os = "linux")]
fn replace(path: &Path, asset: &Asset) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let installed = PathBuf::from(
        std::env::var_os("APPIMAGE").context("Run the installed AppImage to update")?,
    );
    ensure!(
        installed.is_absolute() && installed.symlink_metadata()?.is_file(),
        "Invalid AppImage path"
    );
    let stage = tempfile::NamedTempFile::new_in(installed.parent().context("No install path")?)?;
    fs::copy(path, stage.path())?;
    verify(stage.path(), asset)?;
    stage
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))?;
    stage.as_file().sync_all()?;
    stage.persist(installed)?;
    Ok(())
}
#[cfg(windows)]
fn replace(path: &Path, _asset: &Asset) -> Result<()> {
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    Command::new(path)
        .arg("/S")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x00000008)
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_update_requires_matching_artifact_and_digest() -> Result<()> {
        let tag = "mac-arm64.zip";
        let mut releases = json!([{"tag_name":"v9.0.0","draft":true},{"tag_name":"v4.0.0","prerelease":true},
            {"tag_name":"v3.8.0-beta"},{"tag_name":"v3.10.0","assets":[{"name":"Archangel-Protocol-3.10.0-mac-arm64.zip","digest":format!("sha256:{:x}",Sha256::digest("download"))}]}]);
        let asset = select(&releases, "3.9.9", tag)?.unwrap();
        assert_eq!(asset.version, "3.10.0");
        // A maintenance release can be published after a newer series.
        let backport = json!([{"tag_name":"v3.8.1"}, releases[3]]);
        assert_eq!(select(&backport, "3.9.9", tag)?.unwrap().version, "3.10.0");
        assert_eq!(select(&backport, "3.8.0", tag)?.unwrap().version, "3.10.0");
        assert!(select(&releases, "3.10.0", tag)?.is_none());
        assert!(select(&releases, "4.0.0", tag)?.is_none());
        assert!(select(&releases, "3.0.0", "win-x64.exe").is_err());
        let dir = tempfile::tempdir()?;
        let file = dir.path().join(&asset.name);
        fs::write(&file, b"download")?;
        verify(&file, &asset)?;
        fs::write(&file, b"changed")?;
        assert!(verify(&file, &asset).is_err());
        releases[3]["assets"][0]["digest"] = json!("sha256:123");
        assert!(select(&releases, "3.0.0", tag).is_err());
        Ok(())
    }
}
