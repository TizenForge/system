<img src="icon.svg" alt="" width="96" height="96">

# TizenForge System

Choose your Home app and the services that start with your Samsung TV. System is part of the full setup. You can install [Android apps](https://github.com/TizenForge/tizenforge#install-an-android-app) or [Launcher alone](https://github.com/TizenForge/launcher) without it.

![The TizenForge app shows Launcher as Your Home app. Beside it are two rows for System, one of them with the mark Root, and rows for Firewall and SSH.](docs/app.jpg)

*The picture shows example data. App names belong to their owners.*

## Full setup

Use the [TizenForge CLI](https://github.com/TizenForge/tizenforge#getting-started) on a Linux PC. Root gives full access to the TV. If setup cannot get root, it offers to continue [without root](https://github.com/TizenForge/tizenforge/blob/main/docs/setup.md#set-up-without-root).

```sh
tizenforge setup
```

Setup checks the TV first and stops if the TV cannot run TizenForge. To test the TV without a setup, run `tizenforge check`. It installs nothing.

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

## Root helpers

The optional package TizenForge System (Root) has the parts that need root. `tizenforge setup` installs it when the TV has root.
Install both packages with the same version. Without this package, System has these limits:

- The Home app stays Samsung Home, because only root can change it, see [Home change](docs/home.md#home-change).
- An installation or a removal of an app uses SDB, see [Install without root](docs/android-apps.md#install-without-root).
- Startup corrects the time, but nothing sets the hardware clock.
- A service that you turn off runs until the next start of the TV. A service that the root helpers turned off stays off.
- The Home key always goes through Startup.
- The Launcher cannot end another app, and an Android app can leave processes.
- Android apps cannot play protected streams, and gamepads that the TV does not know do not work.
- Samsung Home gets no tile for the previous Home app.

## More

- [Client API](docs/client.md): how to use System from your app, the requests, the MessagePort protocol and the questions on the TV.
- [Home](docs/home.md): the default Home app, the worker, the rollback and the watch after a crash.
- [How Startup works](docs/startup.md): the first start, the chosen Home app and the start loop protection.
- [On-boot services](docs/on-boot-services.md): why Startup starts the services, and the certificate restriction.
- [Android apps](docs/android-apps.md): the installation of APKs, the operations and the errors.
- [Services and workers](docs/services.md): the Widevine service for ATL, the clock and its NTP servers, the Home key, USB gamepads, and the services that the user turned off.
- [Development](docs/development.md): the build, the workspace, the package entries, the checks and the TV tests.

> Most of the code and the documentation in this repository were written with AI tools.

## License

Copyright (C) 2026 TizenForge contributors.

This program is released under the [GNU General Public License v3.0](LICENSE) (GPL-3.0-only).

TizenForge is an independent project. Samsung, Google and The Linux Foundation do not make, approve or support it. Samsung is a trademark of Samsung Electronics Co., Ltd. Tizen is a trademark of The Linux Foundation. Android and Google Play are trademarks of Google LLC. Other names are trademarks of their owners.

The USB service adapts the plugin `xinput-pads` of
[vetro-plugins](https://github.com/andrearicci93/vetro-plugins), under the MIT license,
see [LICENSE-vetro-plugins](crates/tizenforge-system-root/LICENSE-vetro-plugins).
