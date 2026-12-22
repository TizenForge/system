//! The icons of the apps. A thread decodes them, because a list can have more than 50.
use crate::Picture;
use slint::Image;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use tizenforge_dialog::icon::{self, Logo};

pub struct Pictures {
    paths: Sender<PathBuf>,
    logos: Receiver<(PathBuf, Option<Logo>)>,
    asked: HashSet<PathBuf>,
    ready: HashMap<PathBuf, Picture>,
}

impl Pictures {
    pub fn new() -> Pictures {
        let (paths, work) = channel::<PathBuf>();
        let (done, logos) = channel();
        std::thread::spawn(move || {
            for path in work {
                let logo = icon::load(&path).inspect_err(|e| log::info!("settings: {}: {e}", path.display())).ok().map(icon::logo);
                if done.send((path, logo)).is_err() {
                    break;
                }
            }
        });
        Pictures { paths, logos, asked: HashSet::new(), ready: HashMap::new() }
    }

    /// True when a new picture is ready.
    pub fn step(&mut self) -> bool {
        let mut changed = false;
        while let Ok((path, logo)) = self.logos.try_recv() {
            let Some(logo) = logo else { continue };
            changed = true;
            let picture = Picture {
                logo: Image::from_rgba8(logo.icon.pixels.clone()),
                has_logo: true,
                whole: logo.whole,
                face: logo.face,
                letter: Default::default(),
            };
            self.ready.insert(path, picture);
        }
        changed
    }

    /// The first letter of the name shows until the picture is ready.
    pub fn get(&mut self, path: &Path, name: &str) -> Picture {
        if let Some(picture) = self.ready.get(path) {
            return picture.clone();
        }
        if !path.as_os_str().is_empty() && self.asked.insert(path.into()) {
            let _ = self.paths.send(path.into());
        }
        let (face, letter) = icon::letter(name);
        Picture { face, letter: letter.into(), ..Default::default() }
    }
}
