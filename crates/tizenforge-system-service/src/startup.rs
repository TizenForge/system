//! The TV can open Startup as its Home app. Startup then opens the Home app that this service chose for it.
use crate::files::write_atomic;
use std::path::{Path, PathBuf};
use tizenforge_packages::HomeApp;
use tizenforge_system_boot::{HOME_FILE, default_home, startup_id};

pub(crate) struct Startup {
    pub(crate) id: String,
    /// The data folder of the package. Startup reads the choice from it.
    dir: PathBuf,
    /// The default Home app of the site.
    pub(crate) default: String,
    /// The launcher of the site. It can manage the other apps.
    pub(crate) launcher: String,
    /// The TizenForge app of this package. The user decides there, so its requests need no question.
    pub(crate) settings: String,
}

impl Startup {
    /// `dir` is the data folder of this service.
    pub(crate) fn new(package: &str, dir: &Path) -> Self {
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
    pub(crate) fn is_home(&self) -> bool {
        HomeApp::current().is_ok_and(|home| home == self.id)
    }

    /// The Home app that the user sees.
    pub(crate) fn current(&self) -> tizenforge_app::Result<String> {
        let home = HomeApp::current()?;
        if home != self.id {
            return Ok(home);
        }
        Ok(tizenforge_system_boot::home(&self.dir).unwrap_or_else(|| self.default.clone()))
    }

    /// True for the Home app of the TV and for the Home app that the user sees.
    pub(crate) fn protects(&self, id: &str) -> bool {
        HomeApp::current().is_ok_and(|home| home == id) || self.current().is_ok_and(|home| home == id)
    }

    /// Startup opens this app from now on, and it stays the Home app of the TV.
    pub(crate) fn choose(&self, id: &str) -> std::io::Result<()> {
        write_atomic(&self.dir.join(HOME_FILE), id)
    }
}
