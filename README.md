<img src="icon.svg" alt="" width="96" height="96">

# TizenForge System

> Most of the code and the documentation in this repository were written with AI tools.

TizenForge System is a Rust service for Samsung TVs. Apps ask it to change the Home app and to install Android apps. It also holds the DRM modules for Android apps and sets the clock. The TPK uses the same .NET host as sshd. The launcher is a separate owner app and can start without this service.

The package also has Startup, which is the Home app of the TV. At the first start after power on, it shows the TizenForge logo, sets the clock and starts the services of the installed apps. Then, and at each press of the Home key, it opens the Home app that the user chose.

The third part is the TizenForge app. Its Startup page selects the Home app and turns the services on and off that start with the TV.

![The Startup page. On the left are the Home app and the time server. On the right are three services that start with the TV, each with a switch](docs/app.jpg)

*The picture shows example data. App names belong to their owners.*

To install it, run `tizenforge setup`. The [setup guide](https://tizenforge.github.io/setup.html) shows the steps.


## Package

Run `nix build` for `result/io.github.tizenforge.system.tpk`. A site can use
`system.lib.package { prefix = "org.example"; }` to build the package with
another prefix, here `org.example.system`. The argument `home` names the default Home app of the site,
which is `<prefix>.launcher` without it. `installers` lists more apps that can install Android apps.
`autostart = false` gives a package whose services do not start at boot. The argument
`checkWorker` is only for the smoke test, see [Development](docs/development.md). The service and its clients can have different
certificates. The service entries of the production package share one Rust library, and the
dialog app, the TizenForge app and Startup have their own libraries.
[Development](docs/development.md) describes the entries. The NTP servers are a setting
on the TV and not a build argument, see [Time](docs/services.md#time).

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

## License

Copyright (C) 2026 TizenForge contributors.

This program is released under the [GNU General Public License v3.0](LICENSE) (GPL-3.0-only).

TizenForge is an independent project. Samsung, Google and The Linux Foundation do not make, approve or support it. Samsung is a trademark of Samsung Electronics Co., Ltd. Tizen is a trademark of The Linux Foundation. Android and Google Play are trademarks of Google LLC. Other names are trademarks of their owners.

The USB service adapts the plugin `xinput-pads` of
[vetro-plugins](https://github.com/andrearicci93/vetro-plugins), under the MIT license,
see [LICENSE-vetro-plugins](crates/tizenforge-system-service/LICENSE-vetro-plugins).
