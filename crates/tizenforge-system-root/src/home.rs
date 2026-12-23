//! The Home worker in the root context.
use tizenforge_app::Application;
use tizenforge_system_home::{Tv, change, worker};

pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return Err("the Home worker requires the root context".into());
    }
    let simulate = option_env!("TF_SYSTEM_CHECK").is_some();
    worker::run(app, crate::system(app), simulate, |target| change(&Tv, target).map_err(Into::into))
}
