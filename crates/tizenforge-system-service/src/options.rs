//! The options that the user can turn on or off. Each one is a file in the data folder of the owner service, and the root
//! services read it there.
use std::io;
use std::path::Path;
use tizenforge_system_core::{files, keys};
use tizenforge_system_protocol::SystemOption;

/// The file of an option, and if the option is on while the file exists.
fn file(option: SystemOption) -> (&'static str, bool) {
    match option {
        SystemOption::HomeKey => (keys::OFF, false),
    }
}

pub fn is_on(dir: &Path, option: SystemOption) -> bool {
    let (name, on) = file(option);
    dir.join(name).exists() == on
}

pub fn all(dir: &Path) -> Vec<(SystemOption, bool)> {
    SystemOption::ALL.into_iter().map(|option| (option, is_on(dir, option))).collect()
}

pub fn save(dir: &Path, option: SystemOption, on: bool) -> io::Result<()> {
    if is_on(dir, option) == on {
        return Ok(());
    }
    let (name, on_with_file) = file(option);
    let path = dir.join(name);
    if on == on_with_file { files::write_atomic(&path, "") } else { std::fs::remove_file(path) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ask::Question;
    use crate::owner::{Action, dispatch};
    use tizenforge_app::messages::{Message, RemotePort};
    use tizenforge_system_core::startup::Startup;
    use tizenforge_system_protocol::{PORT, REPLIES, Request, Response, decode, encode_request, encode_set_option};

    #[test]
    fn only_a_change_asks_the_user() {
        let dir = Path::new("/nonexistent");
        let act = |data| {
            let remote = RemotePort::new("org.test.app", REPLIES, false);
            let message = Message { port_name: PORT.into(), remote, data };
            dispatch(&message, Default::default(), dir, &Startup::new("io.github.tizenforge.system", dir), || true).unwrap()
        };
        let now = Response::Options(vec![(SystemOption::HomeKey, true)]);
        for data in [encode_request(7, Request::Options), encode_set_option(7, SystemOption::HomeKey, true)] {
            let Action::Reply(reply) = act(data) else { panic!("no reply") };
            assert_eq!(decode(&reply), Some((7, now.clone())));
        }
        let off = act(encode_set_option(7, SystemOption::HomeKey, false));
        assert!(matches!(off, Action::Ask(7, Question::Option(SystemOption::HomeKey, false))));
        let Action::Reply(reply) = act(encode_request(7, Request::SetOption)) else { panic!("no reply") };
        assert_eq!(decode(&reply), Some((7, Response::Error("invalid".into()))));
    }

    #[test]
    fn an_option_is_a_file() {
        let dir = std::env::temp_dir().join(format!("tf-system-options-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(all(&dir), [(SystemOption::HomeKey, true)]);
        for on in [false, false, true, true] {
            for option in SystemOption::ALL {
                save(&dir, option, on).unwrap();
                assert_eq!(is_on(&dir, option), on);
            }
            assert_eq!(dir.join("keys-off").exists(), !on);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
