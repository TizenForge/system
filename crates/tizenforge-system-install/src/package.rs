use crate::PackageManager;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;
use tizenforge_packages::PackageManager as Packages;

/// pkgcmd without output for this time does not end any more.
const SILENCE: Duration = Duration::from_secs(300);

/// The label of a package that the user can remove, and `None` for a package of the TV. The owner context can read
/// this, so both the `pkgcmd` installer and the SDB installer use it.
pub fn user_app_label(id: &str) -> Result<Option<String>, String> {
    let Some(package) = Packages::package(id).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    if package.is_preloaded || package.is_system_package || !package.is_removable {
        return Ok(None);
    }
    // The TV also reports some of its own libraries as removable, but they show no app.
    let apps = package.applications().map_err(|e| e.to_string())?;
    Ok(apps.iter().any(|app| !app.is_no_display).then_some(package.label))
}

/// The package tool of the TV. It works in the root context only.
pub struct Pkgcmd;

impl PackageManager for Pkgcmd {
    fn install(&self, package: &Path, progress: &mut dyn FnMut(u8)) -> Result<(), String> {
        let mut command = Command::new("/usr/bin/pkgcmd");
        command.args(["-i", "-t", "tpk", "-p"]).arg(package);
        let id = package.file_stem().unwrap_or_default().to_string_lossy();
        run(command, &id, SILENCE, progress)
    }

    fn remove(&self, id: &str) -> Result<(), String> {
        let mut command = Command::new("/usr/bin/pkgcmd");
        command.args(["-u", "-n", id]);
        run(command, id, SILENCE, &mut |_| {})
    }

    fn user_app(&self, id: &str) -> Result<Option<String>, String> {
        user_app_label(id)
    }

    fn enable(&self, id: &str, on: bool) -> Result<(), String> {
        let mut command = Command::new("/usr/bin/pkgcmd");
        // The type `tpk` does not hide the app, and without `--global` pkgcmd waits forever.
        let action = if on { "-A" } else { "-D" };
        command.args([action, "-t", "app", "-n", id, "--global"]);
        run(command, id, SILENCE, &mut |_| {})
    }
}

fn run(mut command: Command, id: &str, silence: Duration, progress: &mut dyn FnMut(u8)) -> Result<(), String> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).spawn().map_err(|e| format!("cannot start pkgcmd: {e}"))?;
    let output = BufReader::new(child.stdout.take().expect("the output is a pipe"));
    let (send, lines) = mpsc::channel();
    thread::spawn(move || {
        for line in output.split(b'\n') {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let mut report = Report::new(id);
    loop {
        let line = match lines.recv_timeout(silence) {
            Ok(line) => line.map_err(|e| e.to_string())?,
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("pkgcmd gave no result in time".into());
            }
        };
        let line = String::from_utf8_lossy(&line);
        if let Some(percent) = report.read(&line) {
            progress(percent);
        } else if !line.trim().is_empty() {
            log::info!("install: {}", line.trim());
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    report.result(status.success())
}

/// The lines of pkgcmd, for example `__return_cb req_id[1] pkg_type[tpk] pkgid[a.b] key[end] val[ok]`.
/// The lines for one app start with `__app_return_cb` and also have `appid[a.b.svc]`.
/// pkgcmd also prints the lines of other packages that change at the same time.
struct Report<'a> {
    /// The app ID for a change of one app, and the package ID for all other changes.
    id: &'a str,
    end: Option<String>,
    error: Option<String>,
}

impl<'a> Report<'a> {
    fn new(id: &'a str) -> Self {
        Self { id, end: None, error: None }
    }

    fn read(&mut self, line: &str) -> Option<u8> {
        let field = |name: &str| {
            let rest = &line[line.find(name)? + name.len()..];
            Some(&rest[..rest.find(']')?])
        };
        if field(" appid[").or_else(|| field(" pkgid["))? != self.id {
            return None;
        }
        let (key, value) = (field(" key[")?, field(" val[")?);
        match key {
            "install_percent" => return value.parse().ok().filter(|p| *p <= 100),
            "end" => self.end = Some(value.into()),
            "error" => self.error = Some(value.into()),
            _ => {}
        }
        None
    }

    fn result(self, success: bool) -> Result<(), String> {
        match (self.end.as_deref(), self.error) {
            (Some("ok"), None) if success => Ok(()),
            (_, Some(code)) => Err(format!("the TV refused the package: {code}")),
            (end, None) => Err(format!("pkgcmd ended with {}", end.unwrap_or("no result"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "__return_cb req_id[1] pkg_type[tpk] pkgid[org.tfprobe.checks]";

    fn read(lines: &[&str], success: bool) -> (Vec<u8>, Result<(), String>) {
        let mut report = Report::new("org.tfprobe.checks");
        let percents = lines.iter().filter_map(|end| report.read(&format!("{LINE} {end}"))).collect();
        (percents, report.result(success))
    }

    #[test]
    fn success_needs_the_end_line_and_the_exit_status() {
        let good = ["key[start] val[install]", "key[install_percent] val[60]", "key[end] val[ok]"];
        assert_eq!(read(&good, true), (vec![60], Ok(())));
        assert!(read(&good, false).1.is_err());
        assert!(read(&good[..2], true).1.is_err());
    }

    #[test]
    fn the_result_of_another_package_has_no_effect() {
        let mut report = Report::new("a.b");
        report.read("__return_cb req_id[1] pkg_type[tpk] pkgid[a.b] key[end] val[ok]");
        report.read("__return_cb req_id[1] pkg_type[tpk] pkgid[a.c] key[end] val[fail]");
        assert_eq!(report.result(true), Ok(()));
    }

    #[test]
    fn the_result_of_an_app_has_the_app_id() {
        let line = |app: &str, end: &str| format!("__app_return_cb req_id[1] pkg_type[app] pkgid[a] appid[{app}] {end}");
        let mut report = Report::new("a.svc");
        report.read(&line("a.svc", "key[start] val[disable_app]"));
        report.read(&line("a.svc", "key[end] val[ok]"));
        report.read(&line("a.other", "key[end] val[fail]"));
        assert_eq!(report.result(true), Ok(()));
        let mut report = Report::new("a.svc");
        report.read(&line("a.other", "key[end] val[ok]"));
        assert!(report.result(true).is_err());
    }

    #[test]
    fn a_command_that_hangs_ends() {
        let mut command = Command::new("sleep");
        command.arg("60");
        let result = run(command, "a.b", Duration::from_millis(50), &mut |_| {});
        assert_eq!(result, Err("pkgcmd gave no result in time".into()));
    }

    #[test]
    fn a_refusal_keeps_the_code() {
        let (_, result) = read(&["key[error] val[118]", "key[end] val[fail]"], false);
        assert_eq!(result, Err("the TV refused the package: 118".into()));
    }
}
