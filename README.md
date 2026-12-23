<img src="icon.svg" alt="" width="96" height="96">

# TizenForge System

Choose your Home app and the services that start with your Samsung TV. System is part of the full setup. You can install [Android apps](https://github.com/TizenForge/tizenforge#install-an-android-app) or [Launcher alone](https://github.com/TizenForge/launcher) without it.

![The TizenForge app shows Launcher as Your Home app. Beside it are two rows for System, one of them with the mark Root, and rows for Firewall and SSH.](docs/app.jpg)

*The picture shows example data. App names belong to their owners.*

## Full setup

Use the [TizenForge CLI](https://github.com/TizenForge/tizenforge#getting-started) on a Linux PC. Root gives full access to the TV. Check support first. If root fails, stop before setup.

```sh
tizenforge check --root
tizenforge setup
```

Review the selected packages before confirming. Setup installs Launcher, System and the [root helpers](#root-helpers) of System. System has three parts.

- **Startup** becomes the TV’s Home app. It opens Launcher by default. When you press Home, it opens the app you selected.
- **System** handles requests to change Home and install Android apps. With the root helpers, it also sets the clock and lets Android apps play protected video.
- **TizenForge** is the settings screen. Choose **Your Home app** or switch individual services on and off under **Startup**.

Samsung Home stays installed. The standalone Launcher does not need these services. See [compatibility and test coverage](https://github.com/TizenForge/tizenforge/blob/main/docs/compatibility.md) before relying on a particular model.

## Undo full setup

On the PC that ran setup, use the saved setup record to undo its changes.

```sh
tizenforge teardown
```

This makes Samsung Home the Home app again. Packages you already had stay installed. This also deletes the active rules of Firewall. The [removal guide](https://github.com/TizenForge/tizenforge/blob/main/docs/setup.md#remove-tizenforge) covers other cases.

## Package

Run `nix build` for `result/io.github.tizenforge.system.tpk`. A site can use
`system.lib.package { prefix = "org.example"; }` to build the package with
another prefix, here `org.example.system`. The argument `home` names the default Home app of the site,
which is `<prefix>.launcher` without it. `installers` lists more apps that can install Android apps.
`autostart = false` gives a package whose services do not start at boot. The argument
`checkWorker` is only for the TV tests, see [Development](docs/development.md). The service and its clients can have different
certificates. The service entries of the production package share one Rust library, and the
dialog app, the TizenForge app and Startup have their own libraries.
[Development](docs/development.md) describes the entries. The NTP servers are a setting
on the TV and not a build argument, see [Time](docs/services.md#time).

## Root helpers

`nix build .#root` gives the optional package TizenForge System (Root), `io.github.tizenforge.system.root`. A site uses
`system.lib.rootPackage { prefix = "org.example"; }`. System finds the package by its ID and starts its workers. Install both
packages with the same version. Without this package, System has these limits:

- A change of the Home app of the TV uses the redirect service, see [Home change](docs/home.md#home-change).
- An installation or a removal of an app uses SDB, see [Install without root](docs/android-apps.md#install-without-root).
- Startup corrects the time, but nothing sets the hardware clock.
- A service that you turn off runs until the next start of the TV. A service that the root helpers turned off stays off.
- The Home key always goes through Startup.
- The Launcher cannot end another app, and an Android app can leave processes.
- Android apps cannot play protected streams, and gamepads that the TV does not know do not work.
- Samsung Home gets no tile for the previous Home app.

## Use the service from an app

The workspace root builds the service TPK. Applications depend on
`tizenforge-system-client`, which uses `tizenforge-system-protocol` for the
wire format. The client never depends on the service.

```toml
tizenforge-system-client = { git = "https://github.com/TizenForge/system.git" }
```

Keep the same platform source in the client and the application, so that
Cargo resolves one `tizenforge-app` crate and the Application and Event types
match. For local development in a sibling checkout, patch the Git source in
`.cargo/config.toml` with `path = "../system/crates/tizenforge-system-client"`.

```rust
use tizenforge_system_client::{Home, SystemClient};

let mut service = SystemClient::new(app, &format!("{prefix}.system"))?;
let status = service.status()?;
let pending = service.default_home()?;
// On an explicit user choice in the launcher settings page
let change = service.set_default_home(Home::Launcher)?;
// The NTP servers and the result of the last synchronization
let time = service.time_servers()?;
```

Keep one client per application, and pass each application event to `service.response(&event)`. [Client API](docs/client.md) gives the rules for the client, the requests, their callers and their errors.

Each installed app with a window can make itself the Home app with `UseLauncher`, after the user confirms it on the TV. An app in C, C# or JavaScript uses the Tizen MessagePort API. An app without this code can also be the Home app: `tizenforge home set <app ID>` selects it. [Make your app the Home screen](docs/client.md#make-your-app-the-home-screen) describes these routes.

The app `<prefix>.system.confirm` asks the user before a change that adds code, deletes data, or controls the whole TV. [Questions on the TV](docs/client.md#questions-on-the-tv) lists the changes and the time limits.

## More

- [Client API](docs/client.md): the requests, the MessagePort protocol and the questions on the TV.
- [Home](docs/home.md): the default Home app, the worker, the rollback and the watch after a crash.
- [How Startup works](docs/startup.md): the first start, the chosen Home app and the start loop protection.
- [On-boot services](docs/on-boot-services.md): why Startup starts the services, and the certificate restriction.
- [Android apps](docs/android-apps.md): the installation of APKs, the operations and the errors.
- [Services and workers](docs/services.md): the Widevine service for ATL, the clock and its NTP servers, the Home key, USB gamepads, and the services that the user turned off.
- [Development](docs/development.md): the workspace, the package entries, the checks and the TV tests.

> Most of the code and the documentation in this repository were written with AI tools.

## License

Copyright (C) 2026 TizenForge contributors.

This program is released under the [GNU General Public License v3.0](LICENSE) (GPL-3.0-only).

TizenForge is an independent project. Samsung, Google and The Linux Foundation do not make, approve or support it. Samsung is a trademark of Samsung Electronics Co., Ltd. Tizen is a trademark of The Linux Foundation. Android and Google Play are trademarks of Google LLC. Other names are trademarks of their owners.

The USB service adapts the plugin `xinput-pads` of
[vetro-plugins](https://github.com/andrearicci93/vetro-plugins), under the MIT license,
see [LICENSE-vetro-plugins](crates/tizenforge-system-root/LICENSE-vetro-plugins).
