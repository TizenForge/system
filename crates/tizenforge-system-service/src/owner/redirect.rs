//! Without root, the Home key cannot change the default Home app. The owner service watches the app in front and
//! opens the selected Home app after Samsung Home comes to the front.
use super::Owner;
use super::home::installed;
use std::time::Duration;
use tizenforge_app::AppControl;
use tizenforge_packages::HomeApp;
use tizenforge_system::{Display, Vconf};

/// The vconf key with the app in front.
const FRONT_APP: &str = "memory/appfw/current_fullscreen_appid";
pub(super) const POLL: Duration = Duration::from_millis(30);

impl Owner<'_> {
    /// Opens the redirect target when Samsung Home comes to the front.
    pub(super) fn check_redirect(&mut self) {
        let Some(target) = self.redirect.clone() else {
            self.front = None;
            return;
        };
        let Ok(Some(front)) = Vconf::get::<String>(FRONT_APP) else {
            return;
        };
        // Launch when the screen comes on, not in standby.
        if !Display::is_on().unwrap_or(false) {
            self.front = None;
            return;
        }
        let changed = self.front.as_deref() != Some(front.as_str());
        self.front = Some(front.clone());
        if !changed || front != HomeApp::SAMSUNG {
            return;
        }
        if !HomeApp::current().is_ok_and(|home| home == HomeApp::SAMSUNG) || target == HomeApp::SAMSUNG || !installed(&target) {
            return;
        }
        match AppControl::new(target.as_str()).send_launch_request_async(self.app) {
            Ok(launch) => log::info!("system: {launch:?} opens {target} after Samsung Home"),
            Err(e) => log::warn!("system: cannot open {target} after Samsung Home: {e}"),
        }
    }
}
