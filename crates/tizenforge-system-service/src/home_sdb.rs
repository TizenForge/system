//! Changes the Home app as the SDK user, which needs no root. AMD refuses the change from the owner user, so this runs
//! `tizenforge-system-home-control` with the .NET host of this package over the SDB connection of the TV.
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tizenforge_app::Application;
use tizenforge_system_home::worker;
use tizenforge_system_install::{Places, Sdb, quote, with_loopback};

/// The file in the data folder that keeps the Host PC IP across a crash.
pub const HOST_IP: &str = "host-ip";
/// The SDK user can write in this folder.
const FOLDER: &str = "/home/owner/share/tmp/sdk_tools/tizenforge-system-home";
const LIBRARY: &str = "libtizenforge_system_home_control.so";
const TIMEOUT: Duration = Duration::from_secs(10);

/// Selects the files for the .NET runtime of the TV, as the `tizenforge` CLI does. An old host has no `--list-runtimes`.
const SCRIPT: &str = r#"cd "$(dirname "$0")" || exit 1
rm -f result-*
runtimes=$(/usr/bin/dotnet --list-runtimes 2>/dev/null; readlink -f /usr/share/dotnet.tizen/netcoreapp)
case "$runtimes" in
    *"NETCore.App "[6-9].* | *"NETCore.App "[1-9][0-9].* | */[6-9].* | */[1-9][0-9].*) net=6 ;;
    *) net=3 ;;
esac
for part in deps runtimeconfig; do
    cp "$part.$net.json" "TizenForge.Loader.$part.json" || exit 1
done
result=$1
shift
exec /usr/bin/dotnet TizenForge.Loader.dll --library libtizenforge_system_home_control.so -- "$PWD/$result" "$@"
"#;

const DEPS: &str = r#"{
  "runtimeTarget": { "name": "@TARGET@", "signature": "" },
  "compilationOptions": {},
  "targets": { "@TARGET@": { "TizenForge.Loader/1.0.0.0": { "runtime": { "TizenForge.Loader.dll": {} } } } },
  "libraries": { "TizenForge.Loader/1.0.0.0": { "type": "project", "serviceable": false, "sha512": "" } }
}
"#;

const CONFIG: &str = r#"{
  "runtimeOptions": {
    "tfm": "@TFM@",
    "rollForward": "@ROLL@",
    "framework": { "name": "Microsoft.NETCore.App", "version": "@VERSION@" },
    "configProperties": { "System.Reflection.Metadata.MetadataUpdater.IsSupported": false }
  }
}
"#;

fn deps(version: &str) -> String {
    DEPS.replace("@TARGET@", &format!(".NETCoreApp,Version=v{version}"))
}

fn config(tfm: &str, roll: &str, version: &str) -> String {
    CONFIG.replace("@TFM@", tfm).replace("@ROLL@", roll).replace("@VERSION@", version)
}

/// The Home worker without root. The owner service starts it when the worker of the root helpers cannot run.
pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let (package, data) = (app.package_id(), app.directory_info().data);
    worker::run(app, package, option_env!("TF_SYSTEM_CHECK").is_some(), |target| change(package, &data, target))
}

/// Makes `target` the Home app and gives an error code for the client. The helper undoes a change that fails.
fn change(package: &str, data: &Path, target: &str) -> Result<(), String> {
    let unavailable = |e: String| {
        log::warn!("system: cannot run the Home helper: {e}");
        String::from("unavailable")
    };
    let places = Places::tv(package);
    let read = |path: &Path| fs::read(path).map_err(|e| unavailable(format!("{}: {e}", path.display())));
    let files = [
        ("TizenForge.Loader.dll", read(&places.host.join("TizenForge.Loader.dll"))?),
        ("libtfloader.so", read(&places.host.join("libtfloader.so"))?),
        (&format!("res/app/{LIBRARY}"), read(&places.apps.join(package).join("res/app").join(LIBRARY))?),
        ("deps.3.json", deps("3.1").into()),
        ("deps.6.json", deps("6.0").into()),
        ("runtimeconfig.3.json", config("netcoreapp3.1", "LatestPatch", "3.1.0").into()),
        ("runtimeconfig.6.json", config("net6.0", "Major", "6.0.0").into()),
        ("run.sh", SCRIPT.into()),
    ];
    let text = with_loopback(&data.join(HOST_IP), |sdb| run_helper(sdb, &files, target)).map_err(unavailable)?;
    parse(&text)
}

fn run_helper(sdb: &Sdb, files: &[(&str, Vec<u8>)], target: &str) -> Result<String, String> {
    sdb.execute_sdk_with_timeout(&format!("mkdir -p {FOLDER}/res/app"), TIMEOUT).map_err(|e| e.to_string())?;
    for (name, data) in files {
        sdb.sync_push(data, &format!("{FOLDER}/{name}"), 0o644).map_err(|e| format!("{name}: {e}"))?;
    }
    // An old result must not count for this change.
    let result = format!("result-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos());
    let command = format!("sh {FOLDER}/run.sh {result} set {}", quote(target));
    sdb.execute_sdk_with_timeout(&command, TIMEOUT).map_err(|e| e.to_string())?;
    let text = sdb.sync_pull(&format!("{FOLDER}/{result}")).map_err(|e| format!("no result: {e}"))?;
    Ok(String::from_utf8_lossy(&text).into_owned())
}

/// The line of the helper: `ok <app>` or `err <code>`.
fn parse(text: &str) -> Result<(), String> {
    match text.trim().split_once(' ') {
        Some(("ok", _)) => Ok(()),
        Some(("err", code)) => Err(code.into()),
        _ => Err("unavailable".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    #[test]
    fn the_script_selects_the_runtime_and_passes_the_arguments() {
        let dir = std::env::temp_dir().join(format!("tf-home-sdb-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dotnet = dir.join("dotnet");
        fs::write(dir.join("run.sh"), SCRIPT.replace("/usr/bin/dotnet", dotnet.to_str().unwrap())).unwrap();
        for part in ["deps", "runtimeconfig"] {
            for net in ["3", "6"] {
                fs::write(dir.join(format!("{part}.{net}.json")), net).unwrap();
            }
        }
        for (runtime, net) in [("3.1.3", "3"), ("6.0.9", "6"), ("8.0.1", "6"), ("10.0.0", "6")] {
            let fake = format!(
                "#!/bin/sh\nif [ \"$1\" = --list-runtimes ]; then echo 'Microsoft.NETCore.App {runtime} [/usr/share/dotnet]'; exit; fi\n[ \"$2\" = --library ] && echo \"ok $6 $7\" > \"$5\"\n"
            );
            fs::write(&dotnet, fake).unwrap();
            fs::set_permissions(&dotnet, fs::Permissions::from_mode(0o755)).unwrap();
            fs::write(dir.join("result-old"), "ok old").unwrap();
            assert!(Command::new("sh").arg(dir.join("run.sh")).args(["result-1", "set", "org.a"]).status().unwrap().success());
            assert_eq!(fs::read_to_string(dir.join("TizenForge.Loader.runtimeconfig.json")).unwrap(), net, "{runtime}");
            assert_eq!(fs::read_to_string(dir.join("result-1")).unwrap(), "ok set org.a\n");
            assert!(!dir.join("result-old").exists());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_the_line_of_the_helper_counts() {
        assert_eq!(parse("ok org.a\n"), Ok(()));
        assert_eq!(parse("err rollback_failed\n"), Err("rollback_failed".into()));
        assert_eq!(parse(""), Err("unavailable".into()));
    }
}
