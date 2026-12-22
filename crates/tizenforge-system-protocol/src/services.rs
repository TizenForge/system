//! The services that Startup starts, and which of them the user turned off.
use crate::{Request, encode_request, valid_id};
use tizenforge_app::Bundle;

/// A service of an installed package that starts at boot. One entry stands for all services of System.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub application_id: String,
    pub label: String,
    /// Empty if the package has no icon.
    pub icon: String,
    /// False for a service that the user turned off.
    pub on: bool,
    pub running: bool,
    /// The package declares that this service runs as root.
    pub root: bool,
    /// The user cannot turn off this service.
    pub required: bool,
    /// The TV always asks the user before it turns off this service.
    pub asks: bool,
}

pub fn encode_set_service(id: u64, application_id: &str, on: bool) -> Bundle {
    let mut data = encode_request(id, Request::SetService);
    data.add("app", application_id);
    data.add("on", on.to_string());
    data
}

/// The service of a `Request::SetService` and its new state.
pub fn decode_set_service(data: &Bundle) -> Option<(String, bool)> {
    let app = data.get("app").filter(|app| valid_id(app))?;
    Some((app.into(), data.get("on")?.parse().ok()?))
}

/// One line for each service: the ID, `on`, `running`, `root`, `required`, `asks`, the icon and the label, with a tab between them.
pub(crate) fn to_text(services: &[Service]) -> String {
    let plain = |text: &str| text.replace(char::is_control, " ");
    let line = |s: &Service| {
        let (icon, label) = (plain(&s.icon), plain(&s.label));
        format!("{}\t{}\t{}\t{}\t{}\t{}\t{icon}\t{label}\n", s.application_id, s.on, s.running, s.root, s.required, s.asks)
    };
    services.iter().map(line).collect()
}

pub(crate) fn from_text(text: &str) -> Option<Vec<Service>> {
    text.lines()
        .map(|line| {
            let mut fields = line.splitn(8, '\t');
            Some(Service {
                application_id: fields.next()?.into(),
                on: fields.next()?.parse().ok()?,
                running: fields.next()?.parse().ok()?,
                root: fields.next()?.parse().ok()?,
                required: fields.next()?.parse().ok()?,
                asks: fields.next()?.parse().ok()?,
                icon: fields.next()?.into(),
                label: fields.next()?.into(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_of_a_service_round_trips() {
        for on in [true, false] {
            assert_eq!(decode_set_service(&encode_set_service(1, "org.test.svc", on)), Some(("org.test.svc".into(), on)));
        }
        assert_eq!(decode_set_service(&encode_set_service(1, "../svc", true)), None);
        assert_eq!(decode_set_service(&encode_request(1, Request::SetService)), None);
    }

    #[test]
    fn a_label_cannot_add_a_service() {
        let service = |label: &str| Service {
            application_id: "org.test.svc".into(),
            label: label.into(),
            icon: String::new(),
            on: true,
            running: false,
            root: true,
            required: false,
            asks: true,
        };
        assert_eq!(from_text(&to_text(&[service("a\nb\ttrue")])), Some(vec![service("a b true")]));
        assert_eq!(from_text(""), Some(vec![]));
        assert_eq!(from_text("org.test.svc\ttrue"), None);
    }
}
