//! The TV can open Startup as its Home app. Startup then opens the Home app that this service chose for it.
use crate::files::write_atomic;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use tizenforge_packages::HomeApp;
use tizenforge_system_boot::{HOME_FILE, default_home, startup_id};

/// System 0.2 opened the app in this file each time Samsung Home came to the front, without root.
const REDIRECT_FILE: &str = "redirect-home";

pub struct Startup {
    pub id: String,
    /// The data folder of the package. Startup reads the choice from it.
    dir: PathBuf,
    /// The default Home app of the site.
    pub default: String,
    /// The launcher of the site. It can manage the other apps.
    pub launcher: String,
    /// The TizenForge app of this package. The user decides there, so its requests need no question.
    pub settings: String,
}

impl Startup {
    /// `dir` is the data folder of this service.
    pub fn new(package: &str, dir: &Path) -> Self {
        let prefix = package.strip_suffix(".system").unwrap_or(package);
        Self {
            id: startup_id(package),
            dir: dir.into(),
            default: default_home(package),
            launcher: format!("{prefix}.launcher"),
            settings: format!("{package}.settings"),
        }
    }

    /// True when the TV opens Startup as its Home app.
    pub fn is_home(&self) -> bool {
        HomeApp::current().is_ok_and(|home| home == self.id)
    }

    /// The Home app that the user sees.
    pub fn current(&self) -> tizenforge_app::Result<String> {
        Ok(self.visible(HomeApp::current()?))
    }

    fn visible(&self, home: String) -> String {
        if home == self.id {
            return tizenforge_system_boot::home(&self.dir).unwrap_or_else(|| self.default.clone());
        }
        home
    }

    /// The target of the redirect that System 0.2 used without root. The owner service removes it.
    pub fn old_redirect(&self) -> Option<String> {
        let id = std::fs::read_to_string(self.dir.join(REDIRECT_FILE)).ok()?;
        Some(id.trim().to_string())
    }

    pub fn remove_old_redirect(&self) -> std::io::Result<()> {
        match std::fs::remove_file(self.dir.join(REDIRECT_FILE)) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// True for the Home app of the TV and for the Home app that the user sees.
    pub fn protects(&self, id: &str) -> bool {
        HomeApp::current().is_ok_and(|home| home == id) || self.current().is_ok_and(|home| home == id)
    }

    /// Startup opens this app from now on, and it stays the Home app of the TV.
    pub fn choose(&self, id: &str) -> std::io::Result<()> {
        write_atomic(&self.dir.join(HOME_FILE), id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_redirect_does_not_hide_samsung_home() {
        let dir = std::env::temp_dir().join(format!("tf-startup-visible-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let startup = Startup::new("org.example.system", &dir);
        std::fs::write(dir.join(REDIRECT_FILE), "org.example.launcher\n").unwrap();
        assert_eq!(startup.old_redirect().as_deref(), Some("org.example.launcher"));
        assert_eq!(startup.visible(HomeApp::SAMSUNG.into()), HomeApp::SAMSUNG);
        assert_eq!(startup.visible(startup.id.clone()), "org.example.launcher");
        startup.choose("org.example.player").unwrap();
        assert_eq!(startup.visible(startup.id.clone()), "org.example.player");
        startup.remove_old_redirect().unwrap();
        startup.remove_old_redirect().unwrap();
        assert_eq!(startup.old_redirect(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
