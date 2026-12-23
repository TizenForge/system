//! Adds the previous Home app to the app bar of Samsung Home, so that it can open again without a network.
//! The root worker runs the unchanged Samsung `app_launcher`. AMD refuses the launch from an app of
//! another package, but not from a root process that no package owns, so a packaged service cannot do this.
use std::os::unix::process::CommandExt;
use std::process::Command;

const APP_LAUNCHER: &str = "/usr/bin/app_launcher";

/// Part of Samsung Home. It does nothing when the app bar already contains the app.
pub const APP_BAR: &str = "com.samsung.tv.home.media";

/// The fixed arguments of `app_launcher`. The owner service gives the ID of an installed app that was the Home app.
pub fn args(home: &str) -> [&str; 6] {
    ["-s", APP_BAR, "addToHomeType", "app", "addToHomeId", home]
}

/// Runs in the root context only. A failure gives a log line, because the change of Home matters more.
pub fn add(home: &str) {
    let mut command = Command::new(APP_LAUNCHER);
    command.args(args(home));
    // A new session detaches the process from the package, so AMD does not refuse the launch.
    // SAFETY: setsid has no preconditions and the closure allocates nothing.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    match command.status() {
        Ok(status) if status.success() => log::info!("system: Samsung Home got a tile for {home}"),
        Ok(status) => log::warn!("system: the tile command gave {status}"),
        Err(e) => log::warn!("system: cannot run the tile command: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_is_fixed_and_names_the_home_app() {
        assert_eq!(
            args("com.spocky.projengmenu"),
            ["-s", "com.samsung.tv.home.media", "addToHomeType", "app", "addToHomeId", "com.spocky.projengmenu",]
        );
    }
}
