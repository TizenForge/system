# Client API

This page shows how to add the client to an app. It also gives the rules for the client, the requests, the MessagePort protocol and the questions that the TV asks the user.

## Add the client to an app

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

## Requests

Keep one client per application. Requests are asynchronous and return IDs.
Pass each application event to `service.response(&event)`. Use a reply only
when its ID matches the pending request. Enable a Home control only after a
status reply with `can_change_home` set. On timeout, disable the toggle and
offer a refresh. Read Home again after a lost write response. Never block the
first frame or auto-submit a pending change on reconnect.

| Request (`op`) | Allowed caller | Reply (`result`) | Errors |
| --- | --- | --- | --- |
| `Status` (`status`) | Each app | `status`: version, uptime, caller's Home write permission and the fallback notice | None |
| `Home` (`home.get`) | Each app | `home`: current Home app ID | `unavailable` |
| `UseLauncher` (`home.launcher`) | Each app with a window, after the answer of the user | `home`: verified ID of the new Home app, which is the caller | `invalid`, `busy`, `cancelled`, `no-root`, `unavailable`, `timeout`, `update_failed`, `rollback_failed` |
| `UseSamsung` (`home.samsung`) | Each app | `home`: verified Samsung Home ID | `busy`, `no-root`, `unavailable`, `timeout`, `update_failed`, `rollback_failed` |
| `UseApp` (`home.app`, `set_home_app`) | Launcher, after the answer of the user, and the TizenForge app | `home`: ID of the new Home app, which is the app in `app` | `denied`, and the errors of `UseLauncher` |
| `Time` (`time.get`, `time_servers`) | Each app | `time`: NTP servers and the result of the last synchronization | None |
| `SetTime` (`time.set`, `set_time_servers`) | TizenForge app | `time`: the new NTP servers | `denied`, `invalid`, `unavailable` |
| `Services` (`services.get`, `services`) | Each app | `services`: each service that starts with the TV, and if it is on and runs | `unavailable` |
| `SetService` (`services.set`, `set_service`) | Each app, after the answer of the user | `services`: the new state | `invalid`, `busy`, `cancelled`, `unavailable` |
| `Options` (`options.get`, `options`) | Each app | `options`: each option of the service, and if it is on | None |
| `SetOption` (`options.set`, `set_option`) | Each app, after the answer of the user | `options`: the new states | `invalid`, `busy`, `cancelled`, `no-root`, `unavailable` |
| `Close` (`app.close`, `close_app`) | Launcher and the Home app | `closing`: the app ID in `app` | `denied`, `invalid`, `not-running`, `no-root`, `unavailable` |
| `InstallRequest::Install` (`install.apk`) | Launcher, `installers`, an Android app that updates itself | `install`: the state of the new job | `invalid`, `denied`, `busy`, `unavailable` |
| `InstallRequest::Remove`, `Disable` (`install.remove`, `install.disable`) | Launcher and `installers` | `install`: the state of the new job | `invalid`, `denied`, `busy`, `home`, `no-root`, `unavailable` |
| `InstallRequest::Enable` (`install.enable`) | Launcher and `installers` | `install`: the state of the new job | `invalid`, `denied`, `busy`, `no-root`, `unavailable` |
| `InstallRequest::Status` (`install.status`) | Launcher, `installers`, Android apps | `install`: the state of the present or last job | `denied` |
| `InstallRequest::Cancel` (`install.cancel`) | Launcher, `installers`, Android apps | `install`: the state of the job | `invalid`, `denied`, `unavailable` |
| Another `op` | Each app | `error` | `unsupported` |

A failed job has the phase `failed` and its code in the field `error` of the state, see [Android apps](android-apps.md).

## Make your app the Home screen

On a TV with root, each installed app with a window can become the Home app. It needs no entry in a list, and its
certificate does not matter. `UseLauncher` makes the caller the Home app, so the previous Home app is
not the Home app after that. Only the launcher of the site,
`<prefix>.launcher`, and the TizenForge app can name another app, with `UseApp`. A service or a widget gets `invalid`.
The user confirms the change on the TV, see [Questions on the TV](#questions-on-the-tv).

When [Startup](startup.md) is the Home app of the TV, it stays the Home app
of the TV. The service then saves the new Home app for Startup, and Startup opens it at boot and at each
press of the Home key. `Home` gives the app that Startup opens. See [Home](home.md#startup).

```rust
// Needs the privileges appmanager.launch and application.info.
let mut service = SystemClient::for_home(app)?.ok_or("no TizenForge System on this TV")?;
let id = service.set_default_home(Home::Launcher)?;
// In the event loop:
if let Some((id, Response::Home { application_id })) = service.response(&event) {}
```

An app in C, C# or JavaScript sends a message with the Tizen MessagePort API. The remote app is
`<prefix>.system`, the remote port is `tf.system.v1`, and both ports are not trusted. The prefix depends
on the site, so find the app with the metadata key `http://tizenforge.github.io/metadata/system`. The message has
the texts `id` (a number) and `op`, which is one of the operations in the table. The service sends the reply
to the local port of the sender, and the Rust client uses `tf.system.reply.v1`. A message without a local port
or without a valid `id` gets no reply. The reply has the same `id`. `result` is `home` with the ID in `home`,
`time` with the texts `servers` and `sync`, `install` with the state in `install`, or `error` with the code in
`error`. The reply to `status` has `result` `status` and the texts `version`, `seconds`,
`can_change_home` and `home_fallback`. [Time](services.md#set-the-servers) and
[Android apps](android-apps.md) give the fields of the other operations.

An app without this code can also be the Home app: `tizenforge home set <app ID>` selects it. When Startup is
the Home app of the TV, `tizenforge home set <app ID>` gives the choice to Startup.

## Turn an option on or off

The service has one option. The request `options.set` has the name in `option` and `true` or `false` in `on`. The reply
to both requests has `result` `options` and one text for each option, with its name and `true` or `false`.

| `SystemOption` | Name | Default | Effect |
| --- | --- | --- | --- |
| `HomeKey` | `home-key` | On | [The Home key](services.md#the-home-key) opens the chosen Home app directly |

The option does not need root, because the owner service writes the file that the root service reads. On the S90C on
2026-12-22, a test app turned an option on and off with the answers of the remote control, and got `cancelled` after
Cancel and Back. The settings of the TV itself are not here, because each app can change them with `TvSetting` of
[tizenforge-system](https://github.com/TizenForge/platform/blob/main/docs/tv-settings.md).

## Turn a service on or off

The request `services.set` has the app ID of a service in `app` and `true` or `false` in `on`. The reply to both requests has
`result` `services` and the list in `services`. Each line is one service: the ID, `true` or `false` for on, the state,
the reason, `true` or `false` for root, `true` or `false` for required, `true` or `false` for a question before each turn off, the path of the icon, and the label, with a tab
between them. The first line stands for the services of System. With the root helpers, the second line stands for their services. Both are required, so a change of them gives `invalid`. The reply to a change comes before the service
starts or ends, so read the list again. [Services that the user turned off](services.md#services-that-the-user-turned-off)
describes which services the list has, and the states and the reasons.

## End an app

First ask the app to end with `ApplicationManager::terminate_background_application`. An app can ignore this request.
When its process still runs after 2 seconds, `close_app` ends it. The request has the app ID in `app` and the process ID
in `pid`, so it cannot end a new start of the app. The app must have a window and an entry in the app list, and it must
not be the caller or the Home app. The [reaper](services.md#leftover-processes) sends `SIGKILL` to the app and its
process group. The reply comes before the end of the app, so read the running apps after it.

## Questions on the TV

The service cannot know if a key press or the app itself sent a request. So the app
`<prefix>.system.confirm` asks the user before a change that adds code, deletes data, or controls the
whole TV. The question is the same for each app, and the certificate does not matter.

| Change | Question |
| --- | --- |
| Install, update, remove or disable an app | Yes |
| Make an app the Home app | Yes, but not when it is the Home app now |
| Change the NTP servers | Yes, but not for the list that is saved now |
| Turn an option on or off | Yes, but not when it has this state now |
| Turn a service on or off | Yes, but not when it has this state now |
| Change to Samsung Home | No |
| Enable an app | No |
| Read a value | No |

The user makes the choice in the TizenForge app of this package, `<prefix>.system.settings`, so its requests cause no second
question. A service with an [`off-warning`](services.md#services-that-the-user-turned-off) is an exception: the TV always asks before
it turns off this service.

The question is a bar of the crate `tizenforge-dialog` near the lower edge, and the app in front stays visible. It shows the icon of the app and the name of the app that asks. For an installation, the icon comes from the APK.

Cancel, Back and a change to another app are a refusal. An installation, a removal or a disable waits 120 seconds for the answer.
A Home change, a change of the NTP servers and a change of an option or a service wait 60 seconds. When the dialog does not run after 10 seconds, the service refuses. The client then gets the error `cancelled`, and nothing changed. Only one
question or installation is open at a time, and another one gets `busy`. The service itself asks nothing
when it selects Samsung Home after crashes. Allow 100 seconds for `home.launcher` and `home.app`, and 85 seconds for `options.set` and `services.set`.
