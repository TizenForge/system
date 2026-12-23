//! The requests of the owner service to the installer.
use crate::from_owner;
use tizenforge_app::Bundle;
use tizenforge_system_install::Job;
use tizenforge_system_protocol::{Action, InstallRequest};

/// `any` is the right of the caller to install each Android app.
pub fn request(number: u64, caller: &str, any: bool, request: &InstallRequest) -> Bundle {
    let mut data = request.encode(number);
    data.add("caller", caller);
    data.add("any", any.to_string());
    data
}

/// Asks for a tile of the previous Home app in Samsung Home.
pub fn tile(home: &str) -> Bundle {
    let mut data = Bundle::default();
    data.add("op", "tile");
    data.add("app", home);
    data
}

/// The app of a `tile` request. The owner names an installed app that was the Home app.
pub fn tile_app<'a>(package: &str, caller: Option<&str>, data: &'a Bundle) -> Option<&'a str> {
    if !from_owner(package, caller) || data.get("op") != Some("tile") {
        return None;
    }
    data.get("app")
}

/// The caller and its right come from the owner service, and only that service can start a job.
pub fn job(package: &str, caller: Option<&str>, data: &Bundle) -> Option<(u64, Job)> {
    if !from_owner(package, caller) {
        return None;
    }
    let number = data.get("id")?.parse().ok()?;
    let caller: String = data.get("caller")?.into();
    let (package, action) = match InstallRequest::decode(data)?.ok()? {
        InstallRequest::Install { files, icon } => {
            let job = Job::Install { files, icon: icon.map(Into::into), caller, any: data.get("any")? == "true" };
            return Some((number, job));
        }
        InstallRequest::Remove { package } => (package, Action::Remove),
        InstallRequest::Disable { package } => (package, Action::Disable),
        InstallRequest::Enable { package } => (package, Action::Enable),
        _ => return None,
    };
    let job = Job::Change { package, action, caller };
    Some((number, job))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tizenforge_system_protocol::Apk;

    #[test]
    fn the_worker_accepts_jobs_of_its_own_package_only() {
        let file = Apk { path: "/a".into(), sha256: "0".repeat(64) };
        let mut data = InstallRequest::Install { files: vec![file], icon: None }.encode(4);
        data.add("caller", "org.store");
        data.add("any", "false");
        assert!(job("org.test.system", Some("org.other"), &data).is_none());
        assert!(job("org.test.system", None, &data).is_none());
        let (number, parsed) = job("org.test.system", Some("org.test.system"), &data).unwrap();
        assert_eq!(number, 4);
        assert!(matches!(parsed, Job::Install { any: false, caller, .. } if caller == "org.store"));
    }

    #[test]
    fn a_tile_request_names_the_app() {
        let data = tile("org.example.home");
        assert_eq!(tile_app("org.test.system", Some("org.test.system"), &data), Some("org.example.home"));
        assert_eq!(tile_app("org.test.system", Some("org.other"), &data), None);
        assert_eq!(tile_app("org.test.system", Some("org.test.system"), &Bundle::default()), None);
    }
}
