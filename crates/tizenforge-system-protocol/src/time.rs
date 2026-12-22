//! The NTP servers of the time service and the result of its last synchronization.
use std::net::IpAddr;
use tizenforge_app::Bundle;

/// The most servers in the list.
pub const MAX_TIME_SERVERS: usize = 4;

/// The result of the last synchronization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeSync {
    /// Seconds since 1970 at the end of the attempt, by the clock of the TV after the change.
    pub at: u64,
    /// The server that answered, or the last server that failed.
    pub server: String,
    /// The error of the clock before the change in milliseconds, or the error of the attempt.
    pub result: Result<i64, String>,
}

impl TimeSync {
    pub fn to_text(&self) -> String {
        let result = match &self.result {
            Ok(offset) => format!("ok {offset}"),
            Err(error) => format!("error {}", error.replace(['\n', '\r'], " ")),
        };
        format!("{}\n{}\n{result}\n", self.at, self.server)
    }

    pub fn from_text(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        let at = lines.next()?.parse().ok()?;
        let server = lines.next()?.to_string();
        let result = match lines.next()?.split_once(' ')? {
            ("ok", offset) => Ok(offset.parse().ok()?),
            ("error", error) => Err(error.into()),
            _ => return None,
        };
        Some(Self { at, server, result })
    }
}

/// A host name or an IPv4 or IPv6 address, without a port.
pub fn valid_time_server(server: &str) -> bool {
    if server.parse::<IpAddr>().is_ok() {
        return true;
    }
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && label.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    // A last label of digits only is a wrong IPv4 address, not a name.
    let last = server.rsplit('.').next().unwrap_or_default();
    server.len() <= 253 && server.split('.').all(label) && !last.bytes().all(|c| c.is_ascii_digit())
}

pub fn valid_time_servers(servers: &[String]) -> bool {
    servers.len() <= MAX_TIME_SERVERS && servers.iter().all(|server| valid_time_server(server))
}

pub(crate) fn add_servers(data: &mut Bundle, servers: &[String]) {
    data.add("servers", servers.join("\n"));
}

/// None for a missing field or a list that is not valid.
pub fn decode_servers(data: &Bundle) -> Option<Vec<String>> {
    let text = data.get("servers")?;
    let servers: Vec<String> = text.split('\n').filter(|line| !line.is_empty()).map(Into::into).collect();
    valid_time_servers(&servers).then_some(servers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_a_name_or_an_address() {
        for server in ["192.0.2.1", "2001:db8::1", "::1", "time.example.com", "example.com", "ntp1", "a-b.example.com"] {
            assert!(valid_time_server(server), "{server}");
        }
        let long = format!("{}.example.com", "a".repeat(64));
        for server in [
            "",
            "192.0.2.1:123",
            "[2001:db8::1]",
            "192.0.2",
            "192.0.2.256",
            "-a.example.com",
            "a-.example.com",
            "a..example.com",
            "example.com.",
            "ntp://example.com",
            "time example.com",
            "time.example.com\n",
            "é.example.com",
            "fe80::1%eth0",
            &long,
        ] {
            assert!(!valid_time_server(server), "{server:?}");
        }
    }

    #[test]
    fn a_list_has_at_most_four_servers() {
        let list = |count: usize| (0..count).map(|n| format!("192.0.2.{n}")).collect::<Vec<_>>();
        assert!(valid_time_servers(&list(0)));
        assert!(valid_time_servers(&list(4)));
        assert!(!valid_time_servers(&list(5)));
        assert!(!valid_time_servers(&["example.com".into(), "bad name".into()]));
    }

    #[test]
    fn a_result_round_trips() {
        for result in [Ok(-1250), Ok(0), Err("timed out".to_string())] {
            let sync = TimeSync { at: 1_797_785_000, server: "time.example.com".into(), result };
            assert_eq!(TimeSync::from_text(&sync.to_text()), Some(sync));
        }
        let sync = TimeSync { at: 1, server: "192.0.2.1".into(), result: Err("a\nb".into()) };
        assert_eq!(TimeSync::from_text(&sync.to_text()).unwrap().result, Err("a b".into()));
        assert_eq!(TimeSync::from_text("1\nexample.com\nmaybe 3\n"), None);
        assert_eq!(TimeSync::from_text(""), None);
    }
}
