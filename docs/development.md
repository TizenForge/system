# Development

This page is for work on the service. The [README](../README.md) describes the use.

## Workspace

The virtual workspace builds six TV libraries and the library of the test probes. `nativeApp` of loader selects each by Cargo
package name. The service uses the protocol, install and home crates. The root helpers also use the DRM crate. The test probes
use the public client and the DRM crate.

| Directory | Purpose |
| --- | --- |
| `crates/tizenforge-system-service` | Owner service, Home worker and the installer without root |
| `crates/tizenforge-system-home` | The Home settings of the TV, with a check and an undo |
| `crates/tizenforge-system-home-control` | The library that changes Home as the SDK user |
| `crates/tizenforge-system-root` | The workers with more rights: Home, installer, services, clock, Home key, USB, reaper and DRM service |
| `crates/tizenforge-system-core` | What the owner service and the workers share: IDs, requests and files. It needs no root |
| `crates/tizenforge-system-install` | Installation of Android apps, without Tizen calls |
| `crates/tizenforge-system-confirm` | Dialog that asks the user before an installation, a removal, a disable, a new Home app and a change of an option or a service |
| `crates/tizenforge-system-settings` | TizenForge app with the Startup page |
| `crates/tizenforge-system-startup` | Startup: the splash, the clock and the services at the start of the TV, and then the chosen Home app |
| `crates/tizenforge-system-boot` | The choices of the user that the owner service writes and Startup reads |
| `crates/tizenforge-system-client` | Application API |
| `crates/tizenforge-system-drm` | Protocol and client of the DRM service, with std only |
| `crates/tizenforge-system-protocol` | MessagePort messages |
| `tests/probes` | Standalone TV test applications |

For a local service build use `cargo build -p tizenforge-system-service`.
Use `-p tizenforge-system-probes` to build the probe library separately.

## Package entries

- `<prefix>.system` runs as the owner with on-boot and auto-restart. It opens
  one Tizen MessagePort for all apps and no network listener. It reads Home directly. When Startup is
  the Home app of the TV, it saves a new choice for Startup, see
  [Startup](home.md#startup).
- `<prefix>.system.home` runs once per write in the owner context and changes Home over SDB. It is the fallback of
  `<prefix>.system.root.home`, which does the change as root, see [Home worker](home.md#home-worker). The owner
  service uses the `appmanager.launch` privilege to request an AppControl reply.
  Each worker checks the caller ID supplied by Tizen. Only the
  owner service of System can request a change. The service names the new
  Home app: the sender for `home.launcher`, and the app in the field `app` for `home.app`.
- `<prefix>.system.install-user` runs as the owner. It installs and removes Android apps over SDB when there is no root.
- `<prefix>.system.root.install` runs as root. It installs, removes, disables and enables Android apps.
- `<prefix>.system.root.drm` runs with the user and the groups of the web browser of the TV, because
  the content decryption modules need them. A client starts it, and it ends after 10 minutes without a session.
- `<prefix>.system.confirm` shows the questions on the TV.
- `<prefix>.system.settings` is the TizenForge app. It shows the Home app and the services that start with the TV, and it is a
  client of the owner service.
- `<prefix>.system.startup` is a hidden UI app. The TV opens it as its Home app, see [How Startup works](startup.md).
- `<prefix>.system.root.services` runs as root. It disables and enables a service of another package,
  see [Services that the user turned off](services.md#services-that-the-user-turned-off).
- `<prefix>.system.root.time` runs as root. The owner service starts it when there are NTP servers, and it ends after an answer.
- `<prefix>.system.root.reap` runs as uid 5001 with the Smack label `System::Privileged` and no capabilities.
  It starts after the end of an Android app and ends the processes that the app leaves, see [Leftover processes](services.md#leftover-processes).
- `<prefix>.system.root.keys` runs as root. It takes the remote controls and opens the Home app of Startup on the Home key,
  see [The Home key](services.md#the-home-key).
- `<prefix>.system.root.usb` runs as root only while a USB device needs it. It gives unknown gamepads a driver,
  see [USB devices](services.md#usb-devices).

On the S90C a root service failed to register a trusted port with error -5, so the
service runs as the owner.

## Testing

Run the commands from the repository root. The TV tests need `TV_HOST`. `tests/tv/check-install.sh` also needs `TV_SIGN_DIR`.

### Host checks

Run `cargo test --workspace --target x86_64-unknown-linux-gnu`,
`cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all --check`
and `nix flake check`. The dev shell builds for the TV by default, so host tests
need the explicit target. Host tests use fake Home settings.

### Pictures of the TizenForge app

`preview/run <out folder> [scene name...]` renders the scenes of `preview/scenes.txt` on the desktop, with a small System in
the place of the real one. Run it outside the dev shell, because the dev shell builds for the TV. Look at the pictures after a
change of the screen.

### TV smoke test

Run the following in Bash.

```bash
mapfile -t packages < <(nix build .#test-service .#probe .#launcher-probe --no-link --print-out-paths)
tizenforge lock -- ./tests/tv/check.sh "${packages[@]}"
```

The package `test-service` sets `checkWorker = true`, which also hides its TizenForge app. Only the TV tests use the argument. The worker of that
package changes no Home setting, and the service always uses the worker, also when Startup is the Home app.
The runner requires unused package IDs and removes the three temporary
packages on exit. None requests autostart or restart. The probes check the
test service's `simulated` version before sending Home commands. The Home
worker of the test runs in the owner context and only simulates each change, so it
needs no root and no SDB connection.

- `org.tfprobe.checks` checks status, `time.get`, `options.get` and `services.get`, and queries the real Home snapshot.
  Its request to switch Home must select itself.
- `org.tfprobe.launcher` checks that the designated launcher can request
  both Home targets. The Home worker applies each change to a fresh in-memory
  snapshot initialized to the opposite target.
- `org.tfprobe.system` uses the real MessagePort, AppControl,
  worker identity check and rollback logic. The test service routes reads
  through the Home worker. Production reads go directly to the owner service.

### Results on the S90C

On 2026-12-18 the production packages (system 0.1.0, launcher 0.11.0) ran on the S90C.
The launcher settings switched Home from Samsung to the launcher, back to Samsung
and to the launcher again. Each write set `home_appid`, `auto_start` and kept
`is_root_cold_boot` at 2. The first write took 4.0 seconds and the next writes
took 0.8 seconds. `tizenforge home set com.samsung.tv.csfs` restored Samsung Home.

After `tizenforge power --root reboot`, the service ran 28 seconds after the boot and Home
stayed the launcher. After `kill -9` of the service, Tizen started it again.
The launcher itself did not start at that boot. A second reboot without the
system package gave the same result, so the service does not cause this.

The log of that boot shows the cause. About 36 seconds after a plain `reboot`,
tv-viewer counts down 5 seconds and starts the QD-OLED off sensing, that is, the
panel care. deviced then puts the TV into background standby, and Tizen starts no
Home in standby. When the screen comes on again, Tizen starts the launcher.
So the reboot check of `tizenforge` fails after a plain reboot even when Home is set.

Manifest order matters on the S90C. The first app in the manifest is the main app of the package, and a launch of it can
start another app of the package. On 2026-12-19, the owner service in this place received its own worker request. On
2026-12-22, the question dialog was the first app. A launch of it started Startup, which was the Home app of the TV, so no
question appeared. When Startup was the first app, a launch of it in the smoke test started the question dialog. A separate
executable name and a custom operation do not help. The exact rule of the TV is not known. So the first entry of `extraApps`
in `flake.nix` is the service `<prefix>.system.first`, which has no function and which nothing starts. It must stay the first
entry. `tests/tv/check.sh` starts each app with a window and looks for its log.

On 2026-12-19 the production packages of an earlier version, which also wrote TV
settings, passed a check of Home changes. The launcher changed Home to Samsung and
back in four rounds. Each write completed within about one second. After a production
reboot, the first worker gave no reply, and the second attempt 86 seconds after the
boot passed. So the autostart manifest order routes the worker correctly after a reboot.

In one run the first switch to Samsung failed and Home stayed the launcher.
Later runs did not repeat it, and the cause is not known. The owner log records
the error code of a failed worker.
