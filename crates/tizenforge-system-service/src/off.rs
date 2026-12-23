//! The services that the user turned off. The TV disables them, and an update of a package enables them again.
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use tizenforge_system_boot::{OFF_FILE, services_off};
use tizenforge_system_core::files::write_atomic;

pub struct Off {
    file: PathBuf,
    ids: BTreeSet<String>,
}

impl Off {
    pub fn load(data: &Path) -> Off {
        Off { file: data.join(OFF_FILE), ids: services_off(data) }
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids.contains(id)
    }

    pub fn set(&mut self, id: &str, on: bool) -> io::Result<()> {
        let mut ids = self.ids.clone();
        if on {
            ids.remove(id)
        } else {
            ids.insert(id.into())
        };
        self.save(ids)
    }

    /// Forgets the services that are not on the TV any more, so a new installation starts again.
    pub fn keep(&mut self, known: impl Fn(&str) -> bool) -> io::Result<()> {
        let ids: BTreeSet<String> = self.ids.iter().filter(|id| known(id)).cloned().collect();
        if ids == self.ids { Ok(()) } else { self.save(ids) }
    }

    fn save(&mut self, ids: BTreeSet<String>) -> io::Result<()> {
        write_atomic(&self.file, &text(&ids))?;
        self.ids = ids;
        Ok(())
    }

    /// The services that the TV must disable and enable.
    pub fn plan(&self, enabled: &[String], disabled: &[String]) -> (Vec<String>, Vec<String>) {
        let pick = |ids: &[String], off| ids.iter().filter(|id| self.contains(id) == off).cloned().collect();
        (pick(enabled, true), pick(disabled, false))
    }
}

fn text(ids: &BTreeSet<String>) -> String {
    ids.iter().map(|id| format!("{id}\n")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("tf-off-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut off = Off::load(&dir);
        off.set("org.test.b", false).unwrap();
        off.set("org.test.a", false).unwrap();
        let mut off = Off::load(&dir);
        assert!(off.contains("org.test.a") && off.contains("org.test.b"));
        off.set("org.test.b", true).unwrap();
        off.keep(|id| id != "org.test.a").unwrap();
        assert!(Off::load(&dir).ids.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_update_needs_a_new_disable_and_a_lost_list_enables_all() {
        let ids = |text: &str| text.split_whitespace().map(String::from).collect::<Vec<_>>();
        let off = Off { file: PathBuf::new(), ids: ["b".to_string()].into() };
        assert_eq!(off.plan(&ids("a b"), &[]), (ids("b"), vec![]));
        assert_eq!(off.plan(&ids("a"), &ids("b c")), (vec![], ids("c")));
        assert_eq!(off.plan(&ids("a"), &ids("b")), (vec![], vec![]));
    }
}
