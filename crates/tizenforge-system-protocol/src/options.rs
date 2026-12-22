//! The options of the service that the user can turn on or off.
use crate::{Request, encode_request};
use tizenforge_app::Bundle;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SystemOption {
    /// The Home key opens the chosen Home app directly. It works only while Startup is the Home app of the TV.
    HomeKey,
}

impl SystemOption {
    pub const ALL: [Self; 1] = [Self::HomeKey];

    pub fn name(self) -> &'static str {
        match self {
            Self::HomeKey => "home-key",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|option| option.name() == value)
    }
}

pub fn encode_set_option(id: u64, option: SystemOption, on: bool) -> Bundle {
    let mut data = encode_request(id, Request::SetOption);
    data.add("option", option.name());
    data.add("on", on.to_string());
    data
}

/// The option of a `Request::SetOption` and its new state.
pub fn decode_set_option(data: &Bundle) -> Option<(SystemOption, bool)> {
    Some((SystemOption::parse(data.get("option")?)?, data.get("on")?.parse().ok()?))
}

pub(crate) fn add_options(data: &mut Bundle, options: &[(SystemOption, bool)]) {
    for (option, on) in options {
        data.add(option.name(), on.to_string());
    }
}

/// Another version of the service can have other options, so this gives only the ones in the reply.
pub(crate) fn options(data: &Bundle) -> Vec<(SystemOption, bool)> {
    SystemOption::ALL.into_iter().filter_map(|option| Some((option, data.get(option.name())?.parse().ok()?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_of_an_option_round_trips() {
        for option in SystemOption::ALL {
            for on in [true, false] {
                assert_eq!(decode_set_option(&encode_set_option(1, option, on)), Some((option, on)));
            }
        }
    }

    #[test]
    fn a_change_needs_a_known_option_and_a_state() {
        assert_eq!(decode_set_option(&encode_request(1, Request::SetOption)), None);
        for (option, on) in [("future", "true"), ("home-key", "1"), ("", "")] {
            let mut data = encode_request(1, Request::SetOption);
            data.add("option", option);
            data.add("on", on);
            assert_eq!(decode_set_option(&data), None);
        }
    }

    #[test]
    fn an_absent_option_is_not_off() {
        let mut data = Bundle::default();
        data.add("future", "true");
        assert_eq!(options(&data), []);
    }
}
