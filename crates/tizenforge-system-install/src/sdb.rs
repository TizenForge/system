//! Installs and removes packages without root, over the SDB transport of the TV. This is the fallback for a TV without
//! root access. With root the service uses `pkgcmd`. The daemon `sdbd` serves one client at a time, and the service
//! runs one job at a time, so one connection is enough. See "Install without root" in docs/android-apps.md.
use crate::PackageManager;
use crate::package::user_app_label;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tizenforge_apk_wrapper::PACKAGE_METADATA;
use tizenforge_packages::ApplicationManager;
pub use tizenforge_sdb::Sdb;
use tizenforge_sdb::{SdbStreamEvent, lock_host};
use tizenforge_system::Vconf;

/// The vconf key with the IP of the host that may use the SDB connection of the TV.
const IP_KEY: &str = "db/sdk/develop/ip";
/// The TV accepts the loopback connection only when the host IP has this value.
const LOOPBACK: &str = "127.0.0.1";
const SDB_PORT: u16 = 26101;
/// The SDK user can write a package only in this folder.
const INSTALL_DIR: &str = "/home/owner/share/tmp/sdk_tools/tmp";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The install and the uninstall must answer in this time.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(300);
/// The last bytes of the output of the TV go in an error.
const TAIL: usize = 300;
/// The output of one command stays below this size.
const MAX_OUTPUT: usize = 64 << 10;

/// Installs and removes packages with `vd_appinstall` and `vd_appuninstall` over SDB. It needs no root.
pub struct SdbPackages {
    /// A file that keeps the saved host IP, so a crash during a job does not lose it.
    saved_ip: PathBuf,
}

impl SdbPackages {
    /// `saved_ip` is a file that only this service can write.
    pub fn new(saved_ip: impl Into<PathBuf>) -> Self {
        Self { saved_ip: saved_ip.into() }
    }
}

/// Connects to `sdbd` of this TV, runs `job` and closes the connection. `saved_ip` is a file that only this package writes.
pub fn with_loopback<T>(saved_ip: &Path, job: impl FnOnce(&Sdb) -> Result<T, String>) -> Result<T, String> {
    // The lock covers the change of the host IP, because another worker must not restore it during this job.
    let _lock = lock_host(|_| log::info!("system: another job uses the SDB connection of the TV")).map_err(|e| e.to_string())?;
    recover(saved_ip);
    let _guard = Loopback::enter(saved_ip)?;
    let sdb = Sdb::connect_to_unlocked((LOOPBACK, SDB_PORT), CONNECT_TIMEOUT)
        .map_err(|e| format!("cannot reach the SDB service of the TV: {e}. Turn on Developer Mode and set the Host PC IP to 127.0.0.1"))?;
    let result = job(&sdb);
    let _ = sdb.close();
    result
}

/// Restores the host IP of a job that a crash stopped before the guard could restore it.
fn recover(saved_ip: &Path) {
    let Ok(old) = fs::read_to_string(saved_ip) else { return };
    if let Err(e) = Vconf::set(IP_KEY, old.as_str()) {
        log::warn!("system: cannot restore the Host PC IP after a crash: {e}");
    } else {
        let _ = fs::remove_file(saved_ip);
    }
}

impl PackageManager for SdbPackages {
    fn install(&self, package: &Path, _: &mut dyn FnMut(u8)) -> Result<(), String> {
        let id = package.file_stem().unwrap_or_default().to_string_lossy();
        let data = fs::read(package).map_err(|e| format!("cannot read the package: {e}"))?;
        with_loopback(&self.saved_ip, |sdb| install(sdb, &id, &data))
    }

    fn remove(&self, id: &str) -> Result<(), String> {
        with_loopback(&self.saved_ip, |sdb| remove(sdb, id))
    }

    fn user_app(&self, id: &str) -> Result<Option<String>, String> {
        user_app_label(id)
    }

    fn enable(&self, _id: &str, _on: bool) -> Result<(), String> {
        Err("the TV needs root access to disable or enable an app".into())
    }

    fn wrappers(&self, android: &str) -> Result<Vec<String>, String> {
        let metadata = BTreeMap::from([(PACKAGE_METADATA.to_string(), android.to_string())]);
        let apps = ApplicationManager::installed_applications_with_metadata(&metadata).map_err(|e| e.to_string())?;
        Ok(apps.into_iter().map(|app| app.package_id).collect())
    }
}

fn install(sdb: &Sdb, id: &str, data: &[u8]) -> Result<(), String> {
    let remote = remote_path(id);
    sdb.sync_push(data, &remote, 0o644).map_err(|e| format!("cannot send the package to the TV: {e}"))?;
    let output = run(sdb, &install_command(id, &remote));
    let _ = sdb.execute_sdk(&format!("rm -f {}", quote(&remote)));
    let output = output?;
    if installed_ok(&output) { Ok(()) } else { Err(reason("the TV refused the package", &output)) }
}

fn remove(sdb: &Sdb, id: &str) -> Result<(), String> {
    let output = run(sdb, &uninstall_command(id))?;
    if removed_ok(&output) { Ok(()) } else { Err(reason("the TV did not remove the package", &output)) }
}

/// Sets the Host PC IP of the TV to the loopback while a connection is open, and restores it after.
struct Loopback {
    saved_ip: PathBuf,
    /// The value to put back, or `None` when the IP was already the loopback.
    restore: Option<String>,
}

impl Loopback {
    fn enter(saved_ip: &Path) -> Result<Self, String> {
        let current = Vconf::get::<String>(IP_KEY).map_err(|e| format!("cannot read the Host PC IP of the TV: {e}"))?;
        if current.as_deref() == Some(LOOPBACK) {
            return Ok(Self { saved_ip: saved_ip.into(), restore: None });
        }
        let old = current.unwrap_or_default();
        // A crash can stop the restore, so the old value also goes to a file.
        if let Err(e) = fs::write(saved_ip, &old) {
            log::warn!("system: cannot save the Host PC IP: {e}");
        }
        Vconf::set(IP_KEY, LOOPBACK).map_err(|e| {
            let _ = fs::remove_file(saved_ip);
            format!("cannot set the Host PC IP to 127.0.0.1: {e}. Set it by hand in Developer Mode")
        })?;
        Ok(Self { saved_ip: saved_ip.into(), restore: Some(old) })
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        let Some(old) = self.restore.take() else { return };
        if let Err(e) = Vconf::set(IP_KEY, old.as_str()) {
            log::warn!("system: cannot restore the Host PC IP: {e}");
        } else {
            let _ = fs::remove_file(&self.saved_ip);
        }
    }
}

/// Opens a shell service and reads its output until the stream closes or the deadline passes.
fn run(sdb: &Sdb, service: &str) -> Result<String, String> {
    let stream = sdb.open_stream(service).map_err(|e| format!("cannot start a command on the TV: {e}"))?;
    let deadline = Instant::now() + COMMAND_TIMEOUT;
    let mut output = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("the TV gave no result in time".into());
        }
        match stream.next_event(remaining) {
            Ok(Some(SdbStreamEvent::Data(data))) => {
                output.extend_from_slice(&data);
                if output.len() > MAX_OUTPUT {
                    output.drain(..output.len() - MAX_OUTPUT);
                }
            }
            Ok(Some(SdbStreamEvent::Closed)) => break,
            Ok(None) => return Err("the TV gave no result in time".into()),
            Err(e) => return Err(format!("the SDB connection failed: {e}")),
        }
    }
    Ok(String::from_utf8_lossy(&output).into_owned())
}

fn remote_path(id: &str) -> String {
    format!("{INSTALL_DIR}/{id}.tpk")
}

fn install_command(id: &str, remote: &str) -> String {
    format!("shell:0 vd_appinstall {} {}", quote(id), quote(remote))
}

fn uninstall_command(id: &str) -> String {
    format!("shell:0 vd_appuninstall {}", quote(id))
}

fn installed_ok(output: &str) -> bool {
    output.contains("install completed")
}

fn removed_ok(output: &str) -> bool {
    output.contains("uninstall completed")
}

/// A single-quoted shell word. The IDs and paths are already valid, so this is a second guard.
pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// A short reason with the last bytes of the output. A refused certificate gets its own text.
fn reason(prefix: &str, output: &str) -> String {
    if output.contains("certificate") {
        return format!(
            "{prefix}: the TV refused the certificate. Install your own certificate on the TV, or use the TizenForge app on a computer"
        );
    }
    format!("{prefix}: {}", tail(output))
}

fn tail(text: &str) -> String {
    let text = text.trim();
    let start = text.char_indices().rev().nth(TAIL - 1).map_or(0, |(index, _)| index);
    text[start..].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_commands_name_the_app_and_the_remote_copy() {
        assert_eq!(remote_path("org.example.App"), "/home/owner/share/tmp/sdk_tools/tmp/org.example.App.tpk");
        let remote = remote_path("org.example.App");
        assert_eq!(
            install_command("org.example.App", &remote),
            "shell:0 vd_appinstall 'org.example.App' '/home/owner/share/tmp/sdk_tools/tmp/org.example.App.tpk'"
        );
        assert_eq!(uninstall_command("org.example.App"), "shell:0 vd_appuninstall 'org.example.App'");
    }

    #[test]
    fn only_the_success_line_counts() {
        assert!(installed_ok("app_id[org.example.App] install completed\n"));
        assert!(!installed_ok("app_id[org.example.App] install failed[118]\n"));
        assert!(removed_ok("org.example.App uninstall completed\n"));
        assert!(!removed_ok("vd_appuninstall failed\n"));
    }

    #[test]
    fn a_refused_certificate_has_its_own_reason() {
        let out = "processing result : certificate not match [-13]\n";
        assert!(reason("the TV refused the package", out).contains("certificate"));
        let other = "x".repeat(400);
        let text = reason("the TV refused the package", &other);
        assert_eq!(text, format!("the TV refused the package: {}", "x".repeat(TAIL)));
    }

    #[test]
    fn a_quote_in_a_value_cannot_break_out() {
        assert_eq!(quote("a'b"), r"'a'\''b'");
    }
}
