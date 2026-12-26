use super::*;
use std::cell::RefCell;
use std::os::unix::fs::symlink;
use tizenforge_system_protocol::Install;

const APK: &[u8] = include_bytes!("../tests/v2-v3.apk");
const ROTATED: &[u8] = include_bytes!("../tests/rotated.apk");
const SPLIT_BASE: &[u8] = include_bytes!("../tests/split-base.apk");
const SPLIT_ABI: &[u8] = include_bytes!("../tests/split-abi.apk");
const SPLIT_OTHER_SIGNER: &[u8] = include_bytes!("../tests/split-abi-ec.apk");
const CALLER: &str = "org.example.store";
const USER_APP: &str = "yPSlpvfeTf";

#[derive(Default)]
struct Tv {
    installed: RefCell<Vec<PathBuf>>,
    removed: RefCell<Vec<String>>,
    enabled: RefCell<Vec<(String, bool)>>,
}

impl PackageManager for Tv {
    fn install(&self, package: &Path, _: &mut dyn FnMut(u8)) -> std::result::Result<(), String> {
        assert!(package.exists());
        self.installed.borrow_mut().push(package.into());
        Ok(())
    }
    fn remove(&self, id: &str) -> std::result::Result<(), String> {
        self.removed.borrow_mut().push(id.into());
        Ok(())
    }
    fn user_app(&self, id: &str) -> std::result::Result<Option<String>, String> {
        Ok((id == USER_APP).then(|| "Media library".into()))
    }
    fn enable(&self, id: &str, on: bool) -> std::result::Result<(), String> {
        self.enabled.borrow_mut().push((id.into(), on));
        Ok(())
    }
}

struct Fixture {
    root: PathBuf,
    places: Places,
    tv: Tv,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn sha(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

fn files(path: &Path, sha256: String) -> Vec<Apk> {
    let path = path.to_str().unwrap().into();
    vec![Apk { path, sha256 }]
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("system-install-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let places = Places {
            data: root.join("data"),
            apps: root.join("apps"),
            work: root.join("work"),
            keys: root.join("keys"),
            host: root.join("host"),
            requests: root.join("requests"),
        };
        for folder in [
            places.data.join(CALLER),
            places.apps.join(ATL).join("shared/res/atl"),
            places.keys.clone(),
            places.host.clone(),
            root.join("state"),
        ] {
            fs::create_dir_all(folder).unwrap();
        }
        Self { root, places, tv: Tv::default() }
    }

    fn apk(&self, data: &[u8]) -> PathBuf {
        self.file("a.apk", data)
    }

    fn file(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.places.data.join(CALLER).join(name);
        fs::write(&path, data).unwrap();
        path
    }

    fn run(&self, job: &Job) -> Install {
        self.answer(job, true)
    }

    fn answer(&self, job: &Job, yes: bool) -> Install {
        let mut record = Record::create(&self.root.join("state"), 5).unwrap();
        answer(&self.root.join("state"), 5, yes).unwrap();
        run(job, &self.places, &self.tv, &mut record);
        assert!(!self.places.work.exists());
        Record::read(&self.root.join("state"))
    }

    fn install(&self, path: PathBuf, sha256: String, caller: &str, any: bool) -> Install {
        self.run(&Job::Install { files: files(&path, sha256), icon: None, caller: caller.into(), any })
    }
}

#[test]
fn an_apk_needs_the_right_hash() {
    let f = Fixture::new("hash");
    let state = f.install(f.apk(APK), sha(b"other"), CALLER, true);
    assert_eq!((state.phase, state.error.as_str()), (Phase::Failed, "changed"));
}

#[test]
fn a_verified_apk_stops_at_the_missing_key() {
    let f = Fixture::new("key");
    let state = f.install(f.apk(APK), sha(APK), CALLER, true);
    assert_eq!(state.error, "no-key", "{state:?}");
    assert_eq!((state.package.as_str(), state.name.as_str()), ("org.example.Test", "org.example.Test"));
    assert_eq!((state.action, state.caller.as_str()), (Action::Install, CALLER));
    assert!(f.tv.installed.borrow().is_empty());
}

#[test]
fn a_damaged_apk_is_refused() {
    let f = Fixture::new("damaged");
    let mut data = APK.to_vec();
    data[200] ^= 1;
    let state = f.install(f.apk(&data), sha(&data), CALLER, true);
    assert!(["signature", "damaged"].contains(&state.error.as_str()), "{state:?}");
}

#[test]
fn the_parts_of_an_app_belong_together() {
    let f = Fixture::new("splits");
    let install = |parts: &[(&str, &[u8])], sha256: Option<String>| {
        let mut all = Vec::new();
        for (name, data) in parts {
            all.extend(files(&f.file(name, data), sha(data)));
        }
        if let Some(sha256) = sha256 {
            all.last_mut().unwrap().sha256 = sha256;
        }
        f.run(&Job::Install { files: all, icon: None, caller: CALLER.into(), any: true })
    };
    let (base, abi) = (("a.apk", SPLIT_BASE), ("b.apk", SPLIT_ABI));
    let state = install(&[abi, base], None);
    assert_eq!(state.error, "no-key", "{state:?}");
    assert_eq!(state.package, "org.example.Test");
    assert_eq!(install(&[base], None).error, "unsupported");
    assert_eq!(install(&[abi], None).error, "unsupported");
    assert_eq!(install(&[base, abi, abi], None).error, "damaged");
    let other = ("b.apk", SPLIT_OTHER_SIGNER);
    assert_eq!(install(&[base, other], None).error, "unsupported");
    assert_eq!(install(&[base, abi], Some(sha(b"x"))).error, "changed");
}

#[test]
fn a_path_outside_the_folder_of_the_caller_is_refused() {
    let f = Fixture::new("path");
    let outside = f.root.join("secret.apk");
    fs::write(&outside, APK).unwrap();
    let folder = f.places.data.join(CALLER);
    symlink(&outside, folder.join("link.apk")).unwrap();
    symlink(&f.root, folder.join("folder")).unwrap();
    for path in [outside, folder.join("link.apk"), folder.join("folder/secret.apk"), folder.join("../../secret.apk"), folder.clone()] {
        let state = f.install(path.clone(), sha(APK), CALLER, true);
        assert_eq!(state.error, "denied", "{path:?}");
    }
    assert_eq!(f.install(f.apk(APK), sha(APK), "..", true).error, "denied");
}

#[test]
fn a_file_that_the_installer_cannot_read_has_its_own_error() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new("unreadable");
    let apk = f.apk(APK);
    fs::set_permissions(&apk, fs::Permissions::from_mode(0o000)).unwrap();
    // SAFETY: geteuid has no preconditions.
    let error = if unsafe { libc::geteuid() } == 0 { "no-key" } else { "unreadable" };
    assert_eq!(f.install(apk, sha(APK), CALLER, true).error, error);
}

#[test]
fn a_root_request_needs_a_file_of_root_in_its_folder() {
    let f = Fixture::new("root");
    let folder = f.places.requests.join("7");
    fs::create_dir_all(&folder).unwrap();
    let apk = folder.join("base.apk");
    fs::write(&apk, APK).unwrap();
    // The tests do not run as root, so the file of the request has another owner.
    assert_eq!(f.install(apk.clone(), sha(APK), "root:7", true).error, "denied");
    assert_eq!(f.install(apk.clone(), sha(APK), "root:8", true).error, "denied");
    assert_eq!(f.install(apk, sha(APK), "root:../7", true).error, "denied");
    assert_eq!(f.install(f.apk(APK), sha(APK), "root:7", true).error, "denied");
}

#[test]
fn an_app_without_the_right_updates_only_itself() {
    let f = Fixture::new("self");
    let state = f.install(f.apk(APK), sha(APK), CALLER, false);
    assert_eq!(state.error, "denied");
}

#[test]
fn the_signer_of_an_installed_app_must_be_known_and_equal() {
    let f = Fixture::new("signer");
    let folder = f.places.apps.join("org.example.Test");
    let file = folder.join(INSTALLED_FILE);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(folder.join("shared/res/app/org.example.Test.apk"), b"").unwrap();
    let state = f.install(f.apk(APK), sha(APK), CALLER, true);
    assert_eq!(state.error, "other-signer");

    let apk = File::open(f.apk(ROTATED)).unwrap();
    let other = App::open(vec![apk], &Limits::default()).unwrap();
    let info = other.info();
    let mut installed = Installed { package: info.package.clone(), version_code: info.version_code, signers: info.signers.clone() };
    installed.signers.certificates = vec![vec![1]];
    installed.signers.lineage.clear();
    fs::write(file, installed.to_json()).unwrap();
    let state = f.install(f.apk(APK), sha(APK), CALLER, true);
    assert_eq!(state.error, "other-signer", "{state:?}");
}

#[test]
fn an_app_of_the_site_has_no_second_copy() {
    let f = Fixture::new("managed");
    let folder = f.places.apps.join("org.example.other");
    fs::create_dir_all(&folder).unwrap();
    for (package, error) in [("org.example.Test2", "no-key"), ("org.example.Test", "managed")] {
        let line = format!("<metadata key=\"{PACKAGE_METADATA}\" value=\"{package}\"/>");
        fs::write(folder.join("tizen-manifest.xml"), line).unwrap();
        let state = f.install(f.apk(APK), sha(APK), CALLER, true);
        assert_eq!(state.error, error);
    }
}

#[test]
fn a_tizen_app_with_the_name_of_the_apk_stays() {
    let f = Fixture::new("tizen");
    fs::create_dir_all(f.places.apps.join("org.example.Test")).unwrap();
    let state = f.install(f.apk(APK), sha(APK), CALLER, true);
    assert_eq!(state.error, "managed");
}

#[test]
fn a_cancel_stops_the_job_and_not_the_next_one() {
    let f = Fixture::new("cancel");
    let folder = f.root.join("state");
    let job = Job::Install { files: files(&f.apk(APK), sha(APK)), icon: None, caller: CALLER.into(), any: true };
    let mut record = Record::create(&folder, 8).unwrap();
    cancel(&folder, 8).unwrap();
    run(&job, &f.places, &f.tv, &mut record);
    assert_eq!(Record::read(&folder).error, "cancelled");
    cancel(&folder, 8).unwrap();
    answer(&folder, 9, true).unwrap();
    let mut record = Record::resume(&folder, 9);
    run(&job, &f.places, &f.tv, &mut record);
    assert_eq!(Record::read(&folder).error, "no-key");
}

#[test]
fn only_android_apps_can_be_removed() {
    let f = Fixture::new("remove");
    let change = |id: &str, action| Job::Change { package: id.into(), action, caller: CALLER.into() };
    let remove = |id: &str| f.run(&change(id, Action::Remove));
    assert_eq!(remove("org.example/../a").error, "denied");
    let id = String::from("org.example.Test");
    assert_eq!(remove(&id).error, "not-installed");
    fs::create_dir_all(f.places.apps.join("io.github.tizenforge.system")).unwrap();
    assert_eq!(remove("io.github.tizenforge.system").error, "denied");
    let shared = f.places.apps.join(&id).join("shared/res/app");
    fs::create_dir_all(&shared).unwrap();
    fs::write(shared.join(format!("{id}.apk")), b"").unwrap();
    let state = f.answer(&change(&id, Action::Remove), false);
    assert_eq!(state.error, "cancelled");
    assert!(f.tv.removed.borrow().is_empty());
    assert_eq!(remove(&id).phase, Phase::Done);
    assert_eq!(*f.tv.removed.borrow(), std::slice::from_ref(&id));
    let refused = |action| f.answer(&change(&id, action), false);
    assert_eq!(refused(Action::Disable).error, "cancelled");
    assert!(f.tv.enabled.borrow().is_empty());
    // This has no question, so the answer has no effect.
    assert_eq!(refused(Action::Enable).phase, Phase::Done);
    for (action, on) in [(Action::Disable, false), (Action::Enable, true)] {
        assert_eq!(f.run(&change(&id, action)).phase, Phase::Done);
        assert_eq!(f.tv.enabled.borrow().last(), Some(&(id.clone(), on)));
    }
}

#[test]
fn the_first_answer_of_the_user_counts() {
    let f = Fixture::new("answer");
    let folder = f.root.join("state");
    let mut record = Record::create(&folder, 3).unwrap();
    answer(&folder, 2, true).unwrap();
    answer(&folder, 3, false).unwrap();
    answer(&folder, 3, true).unwrap();
    assert!(record.confirm(Action::Install).is_err());
}

#[test]
fn an_icon_is_a_small_png_of_the_caller() {
    let f = Fixture::new("icon");
    let png = |width: u32| {
        let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        data.extend(width.to_be_bytes());
        data.extend(8u32.to_be_bytes());
        data
    };
    let icon = f.places.data.join(CALLER).join("a.png");
    for (data, error) in [(png(8), "no-key"), (png(2000), "icon"), (b"GIF".into(), "icon")] {
        fs::write(&icon, data).unwrap();
        let state =
            f.run(&Job::Install { files: files(&f.apk(APK), sha(APK)), icon: Some(icon.clone()), caller: CALLER.into(), any: true });
        assert_eq!(state.error, error);
    }
}

#[test]
fn clean_work_removes_a_leftover_from_a_killed_worker() {
    let f = Fixture::new("clean");
    fs::create_dir_all(&f.places.work).unwrap();
    fs::write(f.places.work.join("a.tpk"), b"leftover").unwrap();
    f.places.clean_work();
    assert!(!f.places.work.exists());
    // A missing folder is the normal case and must not fail.
    f.places.clean_work();
}

#[test]
fn an_app_of_the_user_can_be_removed_but_not_disabled() {
    let f = Fixture::new("user-app");
    let change = |id: &str, action| Job::Change { package: id.into(), action, caller: CALLER.into() };
    let remove = |id: &str| f.run(&change(id, Action::Remove));
    for id in [USER_APP, "com.samsung.tv.store"] {
        assert_eq!(remove(id).error, "not-installed");
        fs::create_dir_all(f.places.apps.join(id)).unwrap();
    }
    assert_eq!(remove("com.samsung.tv.store").error, "denied");
    assert_eq!(f.run(&change(USER_APP, Action::Disable)).error, "denied");
    assert_eq!(f.answer(&change(USER_APP, Action::Remove), false).error, "cancelled");
    assert!(f.tv.removed.borrow().is_empty());
    let state = remove(USER_APP);
    assert_eq!((state.phase, state.label.as_str()), (Phase::Done, "Media library"));
    assert_eq!(*f.tv.removed.borrow(), [USER_APP]);
}

#[test]
fn the_reconcile_request_sends_the_command_and_reads_the_reply() {
    use std::io::{Read, Write};
    let root = std::env::temp_dir().join(format!("system-install-reconcile-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let socket = root.join("sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        stream.read_to_string(&mut line).unwrap();
        stream.write_all(b"scanned 1\n").unwrap();
        line
    });
    let reply = request_reconcile(&socket, "UNMOUNT org.example").unwrap();
    assert_eq!(reply, "scanned 1\n");
    assert_eq!(server.join().unwrap(), "UNMOUNT org.example\n");
    let _ = fs::remove_dir_all(&root);
}
