//! Version 1 of the System MessagePort protocol. Each app on the TV can use it.
use tizenforge_app::Bundle;

mod install;
mod options;
mod services;
mod time;
pub use install::{Action, Apk, Install, InstallRequest, Phase, decode_install, encode_install, valid_id};
pub use options::{SystemOption, decode_set_option, encode_set_option};
pub use services::{Service, ServiceReason, ServiceState, decode_set_service, encode_set_service};
pub use time::{MAX_TIME_SERVERS, TimeSync, decode_servers, valid_time_server, valid_time_servers};

pub const PORT: &str = "tf.system.v1";
/// The manifest of the service has this metadata key, because its ID depends on the site.
pub const METADATA: &str = "http://tizenforge.github.io/metadata/system";
pub const REPLIES: &str = "tf.system.reply.v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Status,
    Home,
    /// Makes the calling app the Home app.
    UseLauncher,
    UseSamsung,
    /// Makes a named app the Home app. Use `encode_use_app`, because the request names the app.
    UseApp,
    /// Reads the NTP servers and the result of the last synchronization.
    Time,
    /// Saves a new list of NTP servers. Use `encode_set_time`, because the request has the list.
    SetTime,
    /// Reads the options of the service.
    Options,
    /// Turns an option on or off. Use `encode_set_option`, because the request names the option.
    SetOption,
    /// Reads the services that start at boot.
    Services,
    /// Turns a service on or off. Use `encode_set_service`, because the request names the service.
    SetService,
    /// Ends an app that did not end after a request. Use `encode_close`, because the request names the app.
    Close,
}

impl Request {
    pub fn name(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Home => "home.get",
            Self::UseLauncher => "home.launcher",
            Self::UseSamsung => "home.samsung",
            Self::UseApp => "home.app",
            Self::Time => "time.get",
            Self::SetTime => "time.set",
            Self::Options => "options.get",
            Self::SetOption => "options.set",
            Self::Services => "services.get",
            Self::SetService => "services.set",
            Self::Close => "app.close",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [
            Self::Status,
            Self::Home,
            Self::UseLauncher,
            Self::UseSamsung,
            Self::UseApp,
            Self::Time,
            Self::SetTime,
            Self::Options,
            Self::SetOption,
            Self::Services,
            Self::SetService,
            Self::Close,
        ]
        .into_iter()
        .find(|r| r.name() == value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Response {
    Status {
        version: String,
        uptime_seconds: u64,
        can_change_home: bool,
        /// Samsung Home replaced a Home app that crashed again and again.
        home_fallback: bool,
    },
    Home {
        application_id: String,
    },
    Time {
        servers: Vec<String>,
        /// None before the first attempt with this list.
        last: Option<TimeSync>,
    },
    /// Each option that this service has, and if it is on.
    Options(Vec<(SystemOption, bool)>),
    Services(Vec<Service>),
    /// The TV ends the process now.
    Closing {
        application_id: String,
    },
    Error(String),
}

pub fn encode_request(id: u64, request: Request) -> Bundle {
    let mut data = Bundle::default();
    data.add("id", id.to_string());
    data.add("op", request.name());
    data
}

pub fn encode_set_time(id: u64, servers: &[String]) -> Bundle {
    let mut data = encode_request(id, Request::SetTime);
    time::add_servers(&mut data, servers);
    data
}

pub fn encode_use_app(id: u64, application_id: &str) -> Bundle {
    let mut data = encode_request(id, Request::UseApp);
    data.add("app", application_id);
    data
}

/// The app of a `Request::UseApp`.
pub fn decode_use_app(data: &Bundle) -> Option<&str> {
    data.get("app").filter(|app| valid_id(app))
}

/// `process_id` is the process that the client saw, so the request cannot end a new start of the app.
pub fn encode_close(id: u64, application_id: &str, process_id: u32) -> Bundle {
    let mut data = encode_request(id, Request::Close);
    data.add("app", application_id);
    data.add("pid", process_id.to_string());
    data
}

/// The app and the process ID of a `Request::Close`.
pub fn decode_close(data: &Bundle) -> Option<(String, u32)> {
    let app = data.get("app").filter(|app| !app.is_empty())?;
    Some((app.into(), data.get("pid")?.parse().ok().filter(|pid| *pid > 1)?))
}

pub fn decode_request(data: &Bundle) -> Option<(u64, Option<Request>)> {
    Some((data.get("id")?.parse().ok()?, data.get("op").and_then(Request::parse)))
}

pub fn encode(id: u64, response: Response) -> Bundle {
    let mut reply = Bundle::default();
    reply.add("id", id.to_string());
    match response {
        Response::Status { version, uptime_seconds, can_change_home, home_fallback } => {
            reply.add("result", "status");
            reply.add("version", version);
            reply.add("seconds", uptime_seconds.to_string());
            reply.add("can_change_home", can_change_home.to_string());
            reply.add("home_fallback", home_fallback.to_string());
        }
        Response::Home { application_id } => {
            reply.add("result", "home");
            reply.add("home", application_id);
        }
        Response::Time { servers, last } => {
            reply.add("result", "time");
            time::add_servers(&mut reply, &servers);
            if let Some(last) = last {
                reply.add("sync", last.to_text());
            }
        }
        Response::Options(list) => {
            reply.add("result", "options");
            options::add_options(&mut reply, &list);
        }
        Response::Services(list) => {
            reply.add("result", "services");
            reply.add("services", services::to_text(&list));
        }
        Response::Closing { application_id } => {
            reply.add("result", "closing");
            reply.add("app", application_id);
        }
        Response::Error(code) => {
            reply.add("result", "error");
            reply.add("error", code);
        }
    }
    reply
}
pub fn decode(data: &Bundle) -> Option<(u64, Response)> {
    let id = data.get("id")?.parse().ok()?;
    let result = match data.get("result")? {
        "status" => Response::Status {
            version: data.get("version")?.into(),
            uptime_seconds: data.get("seconds")?.parse().ok()?,
            can_change_home: data.get("can_change_home")?.parse().ok()?,
            // An older service does not send it.
            home_fallback: data.get("home_fallback") == Some("true"),
        },
        "home" => Response::Home { application_id: data.get("home")?.into() },
        "time" => Response::Time {
            servers: data.get("servers")?.split('\n').filter(|line| !line.is_empty()).map(Into::into).collect(),
            last: data.get("sync").and_then(TimeSync::from_text),
        },
        "options" => Response::Options(options::options(data)),
        "services" => Response::Services(services::from_text(data.get("services")?)?),
        "closing" => Response::Closing { application_id: data.get("app")?.into() },
        "error" => Response::Error(data.get("error")?.into()),
        _ => return None,
    };
    Some((id, result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_one_requests() {
        for (request, op) in [
            (Request::Status, "status"),
            (Request::Home, "home.get"),
            (Request::UseLauncher, "home.launcher"),
            (Request::UseSamsung, "home.samsung"),
            (Request::UseApp, "home.app"),
            (Request::Time, "time.get"),
            (Request::SetTime, "time.set"),
            (Request::Options, "options.get"),
            (Request::SetOption, "options.set"),
            (Request::Services, "services.get"),
            (Request::SetService, "services.set"),
            (Request::Close, "app.close"),
        ] {
            let data = encode_request(u64::MAX, request);
            assert_eq!(data.get("op"), Some(op));
            assert_eq!(decode_request(&data), Some((u64::MAX, Some(request))));
        }
    }

    #[test]
    fn replies_round_trip() {
        for response in [
            Response::Status { version: "1".into(), uptime_seconds: 45, can_change_home: false, home_fallback: true },
            Response::Home { application_id: "org.test.launcher".into() },
            Response::Time { servers: vec![], last: None },
            Response::Time {
                servers: vec!["192.0.2.1".into(), "time.example.com".into()],
                last: Some(TimeSync { at: 1_797_785_000, server: "192.0.2.1".into(), result: Ok(-20) }),
            },
            Response::Time {
                servers: vec!["time.example.com".into()],
                last: Some(TimeSync { at: 5, server: "time.example.com".into(), result: Err("no address".into()) }),
            },
            Response::Options(vec![(SystemOption::HomeKey, true)]),
            Response::Services(vec![
                Service {
                    application_id: "org.test.a".into(),
                    label: "Service A".into(),
                    icon: "/icons/a.png".into(),
                    on: true,
                    state: ServiceState::Running,
                    reason: None,
                    root: true,
                    required: false,
                    asks: true,
                },
                Service {
                    application_id: "b".into(),
                    label: String::new(),
                    icon: String::new(),
                    on: false,
                    state: ServiceState::Stopped,
                    reason: None,
                    root: false,
                    required: true,
                    asks: false,
                },
            ]),
            Response::Closing { application_id: "org.test.app".into() },
            Response::Error("denied".into()),
        ] {
            let reply = encode(123, response.clone());
            assert_eq!(decode(&reply), Some((123, response)));
        }
    }

    #[test]
    fn a_new_list_of_servers_round_trips() {
        for servers in [vec![], vec!["192.0.2.1".to_string()], vec!["2001:db8::1".into(), "time.example.com".into()]] {
            let data = encode_set_time(9, &servers);
            assert_eq!(decode_request(&data), Some((9, Some(Request::SetTime))));
            assert_eq!(decode_servers(&data), Some(servers));
        }
        let five: Vec<String> = (1..=5).map(|n| format!("192.0.2.{n}")).collect();
        assert_eq!(decode_servers(&encode_set_time(1, &five)), None);
        assert_eq!(decode_servers(&encode_set_time(1, &["192.0.2.1:123".into()])), None);
        assert_eq!(decode_servers(&encode_request(1, Request::SetTime)), None);
    }

    #[test]
    fn a_home_request_can_name_an_app() {
        assert_eq!(decode_use_app(&encode_use_app(1, "org.test.app")), Some("org.test.app"));
        for wrong in ["", "../app", "a b"] {
            assert_eq!(decode_use_app(&encode_use_app(1, wrong)), None);
        }
        assert_eq!(decode_use_app(&encode_request(1, Request::UseApp)), None);
    }

    #[test]
    fn a_close_request_names_one_process() {
        assert_eq!(decode_close(&encode_close(1, "org.test.app", 4711)), Some(("org.test.app".into(), 4711)));
        for (app, pid) in [("", 4711), ("org.test.app", 0), ("org.test.app", 1)] {
            assert_eq!(decode_close(&encode_close(1, app, pid)), None);
        }
        assert_eq!(decode_close(&encode_request(1, Request::Close)), None);
    }

    #[test]
    fn unknown_operations_are_distinct_from_invalid_ids() {
        let mut data = Bundle::default();
        data.add("op", "future");
        assert!(decode_request(&data).is_none());
        data.add("id", "4");
        assert_eq!(decode_request(&data), Some((4, None)));
        data.add("result", "status");
        assert!(decode(&data).is_none());
    }
}
