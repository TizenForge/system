//! The question about an installation, a removal, a new Home app, an option or a service that starts at boot. It reads the question from the private folder
//! of this package, so an app that starts the dialog cannot change the text.
use std::error::Error;
use std::path::Path;
use tizenforge_app::Application;
use tizenforge_dialog::{Answer, Dialog, Sign, icon};
use tizenforge_packages::{ApplicationManager, PackageManager};
use tizenforge_system_boot::off_warning;
use tizenforge_system_install::{Record, answer, picture};
use tizenforge_system_protocol::{Action, Install, Phase, SystemOption};

tizenforge_app::app_main!(main);

fn main(app: &Application) -> Result<(), Box<dyn Error>> {
    let folder = app.directory_info().data;
    let state = Record::read(&folder);
    if state.phase != Phase::Confirming {
        return Ok(());
    }
    let open = {
        let (folder, job) = (folder.clone(), state.job);
        move || {
            let now = Record::read(&folder);
            now.job == job && now.phase == Phase::Confirming
        }
    };
    let yes = match dialog(&state, &folder).run(app, open)? {
        Answer::Choice(index) => index == 1,
        Answer::Dismissed => false,
        Answer::Closed => return Ok(()),
    };
    answer(&folder, state.job, yes)?;
    Ok(())
}

fn dialog(state: &Install, folder: &Path) -> Dialog {
    let (label, path) = installed(&state.package);
    let app = |path: &Path| Sign::App(icon::load(path).ok().map(icon::logo));
    let mut dialog = Dialog {
        sign: app(&path),
        question: "Continue?",
        name: if state.label.is_empty() { label } else { state.label.clone() },
        caller: installed(&state.caller).0,
        detail: String::new(),
        answers: vec!["Cancel", "Continue"],
        wall: None,
    };
    let (question, detail, accept) = match state.action {
        Action::Install => ("Install {}?", format!("{} {}", state.name, state.version), "Install"),
        Action::Update => ("Update {}?", format!("{} {}", state.name, state.version), "Update"),
        Action::Reinstall => ("Install {} again?", format!("{} {}", state.name, state.version), "Install"),
        Action::Remove => ("Remove {}?", "This also deletes its data".into(), "Remove"),
        Action::Disable => ("Disable {}?", "It cannot start until you enable it".into(), "Disable"),
        Action::Home => ("Use {} as Home?", String::new(), "Use"),
        Action::TurnOn | Action::TurnOff => {
            let on = state.action == Action::TurnOn;
            let (name, detail) = match SystemOption::parse(&state.package) {
                Some(SystemOption::HomeKey) if on => ("Fast Home key", "TizenForge reads the remote control"),
                Some(SystemOption::HomeKey) => ("Fast Home key", "The TV opens Home itself again"),
                None => return service(dialog, state, on),
            };
            dialog.sign = Sign::App(None);
            dialog.name = name.into();
            if on { ("Turn on {}?", detail.into(), "Turn on") } else { ("Turn off {}?", detail.into(), "Turn off") }
        }
        Action::Enable | Action::Unknown => return dialog,
    };
    // The new package has the icon that the user gets. Before it, the TV has only the old one or none.
    if matches!(state.action, Action::Install | Action::Update | Action::Reinstall) {
        dialog.sign = app(&picture(folder));
    }
    (dialog.question, dialog.detail, dialog.answers) = (question, detail, vec!["Cancel", accept]);
    dialog
}

/// The question about a service that starts at boot.
fn service(dialog: Dialog, state: &Install, on: bool) -> Dialog {
    // The user pressed the switch in the TizenForge app, so no other app asks.
    let own = state.caller.ends_with(".system.settings");
    let warning = ApplicationManager::installed_application(&state.package).ok().flatten().and_then(|app| off_warning(&app));
    let (question, detail, accept) = match (on, warning) {
        (true, _) => ("Turn on {}?", "It runs in the background and starts with the TV".into(), "Turn on"),
        (false, Some(warning)) => ("Turn off {}?", warning, "Turn off"),
        (false, None) => ("Turn off {}?", "It ends now and does not start with the TV".into(), "Turn off"),
    };
    Dialog {
        question,
        detail: if own { format!("{detail}.") } else { detail },
        caller: if own { String::new() } else { dialog.caller },
        answers: vec!["Cancel", accept],
        ..dialog
    }
}

/// The label and the icon of an app or a package on the TV. An unknown one has only its ID.
fn installed(id: &str) -> (String, std::path::PathBuf) {
    if let Ok(Some(app)) = ApplicationManager::installed_application(id) {
        return (app.label, app.icon_path);
    }
    match PackageManager::package(id) {
        Ok(Some(package)) if !package.label.is_empty() => (package.label, package.icon_path),
        _ => (id.into(), Default::default()),
    }
}
