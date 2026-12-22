//! The installation of Android apps. One job runs at a time, and a client reads its state with `install.status`.
use crate::encode;
use tizenforge_app::Bundle;

/// An app has one split for each feature, ABI, density and language at most.
const MAX_FILES: usize = 200;

/// A file in the data folder of the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Apk {
    pub path: String,
    /// The SHA-256 of the file in lower-case hexadecimal.
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallRequest {
    /// Wraps and installs an app: its base APK and its splits in any order.
    Install {
        files: Vec<Apk>,
        /// A PNG file in the same folder, for an app whose own icon is not a picture.
        icon: Option<String>,
    },
    /// Removes an installed wrapper. The launcher and `installers` can also remove an app that the user installed.
    Remove {
        package: String,
    },
    /// Stops an installed wrapper from starting until `Enable`. The package stays on the TV.
    Disable {
        package: String,
    },
    Enable {
        package: String,
    },
    Status,
    Cancel {
        job: u64,
    },
}

impl InstallRequest {
    pub fn encode(&self, id: u64) -> Bundle {
        let mut data = Bundle::default();
        data.add("id", id.to_string());
        match self {
            Self::Install { files, icon } => {
                let lines = |field: fn(&Apk) -> &str| files.iter().map(field).collect::<Vec<_>>().join("\n");
                data.add("op", "install.apk");
                data.add("path", lines(|file| &file.path));
                data.add("sha256", lines(|file| &file.sha256));
                if let Some(icon) = icon {
                    data.add("icon", icon);
                }
            }
            Self::Remove { package } => {
                data.add("op", "install.remove");
                data.add("package", package);
            }
            Self::Disable { package } => {
                data.add("op", "install.disable");
                data.add("package", package);
            }
            Self::Enable { package } => {
                data.add("op", "install.enable");
                data.add("package", package);
            }
            Self::Status => data.add("op", "install.status"),
            Self::Cancel { job } => {
                data.add("op", "install.cancel");
                data.add("job", job.to_string());
            }
        }
        data
    }

    /// None for another operation. An error is a missing or invalid field.
    pub fn decode(data: &Bundle) -> Option<Result<Self, &'static str>> {
        let field = |key| data.get(key).map(str::to_owned).ok_or("invalid");
        let package = || field("package").and_then(|id| valid_id(&id).then_some(id).ok_or("invalid"));
        Some(match data.get("op")? {
            "install.apk" => field("path").and_then(|path| {
                let sha256 = field("sha256")?;
                let hash = |text: &str| text.len() == 64 && text.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
                let (paths, hashes) = (path.split('\n'), sha256.split('\n'));
                let count = paths.clone().count();
                if count > MAX_FILES || count != hashes.clone().count() || !hashes.clone().all(hash) {
                    return Err("invalid");
                }
                let files = paths.zip(hashes).map(|(path, sha256)| Apk { path: path.into(), sha256: sha256.into() }).collect();
                let icon = data.get("icon").map(str::to_owned);
                Ok(Self::Install { files, icon })
            }),
            "install.remove" => package().map(|package| Self::Remove { package }),
            "install.disable" => package().map(|package| Self::Disable { package }),
            "install.enable" => package().map(|package| Self::Enable { package }),
            "install.status" => Ok(Self::Status),
            "install.cancel" => field("job").and_then(|job| Ok(Self::Cancel { job: job.parse().map_err(|_| "invalid")? })),
            _ => return None,
        })
    }
}

/// A package ID is also a folder name, so it must not contain a path.
pub fn valid_id(id: &str) -> bool {
    !id.starts_with('.')
        && (1..=128).contains(&id.len())
        && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// No job ran yet.
    Idle,
    Queued,
    Copying,
    Verifying,
    /// The TV asks the user. The other fields of the state describe the question.
    Confirming,
    Building,
    /// The TV installs the package. A cancel has no effect from here.
    Installing,
    Removing,
    /// The TV disables or enables the package.
    Changing,
    Done,
    Failed,
}

impl Phase {
    const ALL: [Self; 11] = [
        Self::Idle,
        Self::Queued,
        Self::Copying,
        Self::Verifying,
        Self::Confirming,
        Self::Building,
        Self::Installing,
        Self::Removing,
        Self::Changing,
        Self::Done,
        Self::Failed,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Queued => "queued",
            Self::Copying => "copying",
            Self::Verifying => "verifying",
            Self::Confirming => "confirming",
            Self::Building => "building",
            Self::Installing => "installing",
            Self::Removing => "removing",
            Self::Changing => "changing",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == raw)
    }
    pub fn is_final(self) -> bool {
        matches!(self, Self::Idle | Self::Done | Self::Failed)
    }
}

/// What the job does to the package.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Action {
    /// The job did not read the package yet.
    #[default]
    Unknown,
    Install,
    Update,
    /// The same version again.
    Reinstall,
    Remove,
    Disable,
    Enable,
    /// Not an installation: the user decides if the app becomes the Home app.
    Home,
    /// Not an installation: the user decides about an option of the service. `package` has its name.
    TurnOn,
    TurnOff,
}

impl Action {
    const ALL: [Self; 10] = [
        Self::Unknown,
        Self::Install,
        Self::Update,
        Self::Reinstall,
        Self::Remove,
        Self::Disable,
        Self::Enable,
        Self::Home,
        Self::TurnOn,
        Self::TurnOff,
    ];
    /// The other actions have no installer job.
    pub fn is_installation(self) -> bool {
        !matches!(self, Self::Home | Self::TurnOn | Self::TurnOff)
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Unknown => "",
            Self::Install => "install",
            Self::Update => "update",
            Self::Reinstall => "reinstall",
            Self::Remove => "remove",
            Self::Disable => "disable",
            Self::Enable => "enable",
            Self::Home => "home",
            Self::TurnOn => "on",
            Self::TurnOff => "off",
        }
    }
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.name() == raw)
    }
}

/// The present job, or the last one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Install {
    pub job: u64,
    pub phase: Phase,
    /// The progress of the phase.
    pub percent: u8,
    /// The Tizen package ID, when it is known.
    pub package: String,
    pub label: String,
    pub action: Action,
    /// The Android package name.
    pub name: String,
    /// The Android version name.
    pub version: String,
    /// The Tizen ID of the app that asked.
    pub caller: String,
    /// A code, only for `Phase::Failed`.
    pub error: String,
    /// An English text with the reason, only for `Phase::Failed`.
    pub detail: String,
}

impl Install {
    pub fn new(job: u64, phase: Phase) -> Self {
        Self {
            job,
            phase,
            percent: 0,
            package: String::new(),
            label: String::new(),
            action: Action::Unknown,
            name: String::new(),
            version: String::new(),
            caller: String::new(),
            error: String::new(),
            detail: String::new(),
        }
    }

    pub fn fail(&mut self, code: &str, detail: impl Into<String>) {
        self.phase = Phase::Failed;
        self.error = code.into();
        self.detail = detail.into();
    }

    /// One line per field, the form of the file that the worker writes.
    pub fn to_text(&self) -> String {
        let line = |text: &str| text.replace(['\n', '\r', '\0'], " ");
        format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
            self.job,
            self.phase.name(),
            self.percent,
            line(&self.package),
            line(&self.label),
            self.action.name(),
            line(&self.name),
            line(&self.version),
            line(&self.caller),
            line(&self.error),
            line(&self.detail)
        )
    }

    pub fn from_text(text: &str) -> Option<Self> {
        let mut lines = text.split('\n');
        Some(Self {
            job: lines.next()?.parse().ok()?,
            phase: Phase::parse(lines.next()?)?,
            percent: lines.next()?.parse().ok()?,
            package: lines.next()?.into(),
            label: lines.next()?.into(),
            action: Action::parse(lines.next()?)?,
            name: lines.next()?.into(),
            version: lines.next()?.into(),
            caller: lines.next()?.into(),
            error: lines.next()?.into(),
            detail: lines.next()?.into(),
        })
    }
}

pub fn encode_install(id: u64, result: Result<&Install, &str>) -> Bundle {
    let install = match result {
        Err(code) => return encode(id, crate::Response::Error(code.into())),
        Ok(install) => install,
    };
    let mut reply = Bundle::default();
    reply.add("id", id.to_string());
    reply.add("result", "install");
    reply.add("install", install.to_text());
    reply
}

pub fn decode_install(data: &Bundle) -> Option<(u64, Result<Install, String>)> {
    let id = data.get("id")?.parse().ok()?;
    match data.get("result")? {
        "install" => Some((id, Ok(Install::from_text(data.get("install")?)?))),
        "error" => Some((id, Err(data.get("error")?.into()))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apk(path: &str) -> Apk {
        Apk { path: path.into(), sha256: "0a".repeat(32) }
    }

    #[test]
    fn requests_round_trip() {
        for request in [
            InstallRequest::Install { files: vec![apk("/a/b c.apk")], icon: None },
            InstallRequest::Install { files: vec![apk("/a"), apk("/b")], icon: Some("/a.png".into()) },
            InstallRequest::Remove { package: "org.example.app".into() },
            InstallRequest::Disable { package: "a.b".into() },
            InstallRequest::Enable { package: "a.b".into() },
            InstallRequest::Status,
            InstallRequest::Cancel { job: 7 },
        ] {
            assert_eq!(InstallRequest::decode(&request.encode(3)), Some(Ok(request)));
        }
        let other = crate::encode_request(1, crate::Request::Status);
        assert_eq!(InstallRequest::decode(&other), None);
    }

    #[test]
    fn invalid_fields_are_refused() {
        for request in [
            InstallRequest::Install { files: vec![Apk { sha256: "0A".repeat(32), ..apk("/a") }], icon: None },
            InstallRequest::Install { files: Vec::new(), icon: None },
            InstallRequest::Install { files: vec![apk("/a\n/b")], icon: None },
            InstallRequest::Install { files: vec![apk("/a"); MAX_FILES + 1], icon: None },
            InstallRequest::Remove { package: "../a".into() },
            InstallRequest::Disable { package: "a/b".into() },
        ] {
            assert_eq!(InstallRequest::decode(&request.encode(3)), Some(Err("invalid")));
        }
    }

    #[test]
    fn a_state_round_trips_and_keeps_its_lines() {
        let mut install = Install::new(9, Phase::Building);
        install.label = "Two words".into();
        install.action = Action::Update;
        install.caller = "org.example.store".into();
        install.fail("signature", "the signature\nis wrong");
        let reply = encode_install(4, Ok(&install));
        install.detail = "the signature is wrong".into();
        assert_eq!(decode_install(&reply), Some((4, Ok(install))));
        assert_eq!(decode_install(&encode_install(4, Err("busy"))), Some((4, Err("busy".into()))));
    }
}
