//! The services that Startup starts, and which of them the user turned off.
use crate::{Request, encode_request, valid_id};
use tizenforge_app::Bundle;

/// What the process of a service does now. `Service::on` is the wish of the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    /// No process, and System does not start one.
    Stopped,
    /// System starts it, also again after an end.
    Starting,
    Running,
    /// The user turned it off, and System ends it.
    Stopping,
    /// It must run, but it does not stay.
    Failed,
}

/// Why the state is not the wish of the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceReason {
    /// It ended several times in a row soon after the start. System tries again with longer waits.
    KeepsStopping,
    NoRoot,
    /// Only the next start of the TV ends it.
    UntilRestart,
    /// The TV starts it itself at boot, and only root can change this.
    StartedByTv,
}

impl ServiceState {
    const ALL: [Self; 5] = [Self::Stopped, Self::Starting, Self::Running, Self::Stopping, Self::Failed];

    pub fn name(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Failed => "failed",
        }
    }
}

impl ServiceReason {
    const ALL: [Self; 4] = [Self::KeepsStopping, Self::NoRoot, Self::UntilRestart, Self::StartedByTv];

    pub fn name(self) -> &'static str {
        match self {
            Self::KeepsStopping => "keeps-stopping",
            Self::NoRoot => "no-root",
            Self::UntilRestart => "until-restart",
            Self::StartedByTv => "started-by-tv",
        }
    }
}

/// A service of an installed package that starts at boot. One entry stands for all services of System.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub application_id: String,
    pub label: String,
    /// Empty if the package has no icon.
    pub icon: String,
    /// False for a service that the user turned off.
    pub on: bool,
    pub state: ServiceState,
    pub reason: Option<ServiceReason>,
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

/// One line for each service: the ID, `on`, the state, the reason, `root`, `required`, `asks`, the icon and the label, with a
/// tab between them. The reason can be empty.
pub(crate) fn to_text(services: &[Service]) -> String {
    let plain = |text: &str| text.replace(char::is_control, " ");
    let line = |s: &Service| {
        let (icon, label) = (plain(&s.icon), plain(&s.label));
        let (id, state, reason) = (&s.application_id, s.state.name(), s.reason.map_or("", ServiceReason::name));
        format!("{id}\t{}\t{state}\t{reason}\t{}\t{}\t{}\t{icon}\t{label}\n", s.on, s.root, s.required, s.asks)
    };
    services.iter().map(line).collect()
}

pub(crate) fn from_text(text: &str) -> Option<Vec<Service>> {
    text.lines()
        .map(|line| {
            let mut fields = line.splitn(9, '\t');
            Some(Service {
                application_id: fields.next()?.into(),
                on: fields.next()?.parse().ok()?,
                state: {
                    let name = fields.next()?;
                    ServiceState::ALL.into_iter().find(|state| state.name() == name)?
                },
                // A newer System can have more reasons.
                reason: {
                    let name = fields.next()?;
                    ServiceReason::ALL.into_iter().find(|reason| reason.name() == name)
                },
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
            state: ServiceState::Failed,
            reason: Some(ServiceReason::NoRoot),
            root: true,
            required: false,
            asks: true,
        };
        assert_eq!(from_text(&to_text(&[service("a\nb\ttrue")])), Some(vec![service("a b true")]));
        assert_eq!(from_text(""), Some(vec![]));
        assert_eq!(from_text("org.test.svc\ttrue"), None);
    }
}
