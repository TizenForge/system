//! The Home worker in the SDK context. The loader gives it this user through the root session.
use tizenforge_app::Application;
use tizenforge_system_home::{Tv, change, worker};

/// AMD lets this user change the Home app.
const SDK_USER: u32 = 901;

pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != SDK_USER {
        return Err("the Home worker requires the SDK context".into());
    }
    let simulate = option_env!("TF_SYSTEM_CHECK").is_some();
    worker::run(app, crate::system(app), simulate, |target| change(&Tv, target).map_err(Into::into))
}
