# Services and workers

The owner service `<prefix>.system` runs all the time. It answers the requests of the apps and starts the workers. With the
root helpers, the [Home key service](#the-home-key) also runs all the time and holds the remote controls. Each service has two processes,
which use about 3 MB of memory and 6 MB of swap on the S90C, so the other tasks run only while there is work:

| Entry | Starts | Ends |
|---|---|---|
| [`time`](#time) | after the boot, for a new list of servers, and every 6 hours | after an answer of a server |
| [`reap`](#leftover-processes) | when an Android app ends, or for a request to end an app | when no leftover is there |
| [`usb`](#usb-devices) | when a pad has no driver | when no pad needs it |
| [`drm`](#drm) | when an app needs it; the app starts it | after 10 minutes without a session |

These rules apply to a new task:

- The owner service has no root rights. It watches for the event and starts a worker.
- A worker reads the state itself and decides what to do. So a start without need does no harm.
- A worker that takes a value checks that the caller is the owner service.
- A service with more rights stays only when it must hold something all the time.
- Tasks that can fail in different ways do not share a process.

AMD starts on-boot services about 30 seconds after the Home app. When [Startup](startup.md) is the Home app, it starts them at once. Startup also sets the clock from the hardware clock before the time worker starts.

## DRM

The service `<prefix>.system.root.drm` lets the Android apps of ATL play streams with
Widevine. The TV lets only system processes open its content decryption modules,
so this service opens them for the apps. The kernel refuses the module files with `EPERM` in a normal app, also with the
privileges `drmplay` and `tee.client`. A library in the app can therefore not replace the service. The service only passes
the calls of an app to the modules. The modules of the TV still check each license and decrypt each packet.
The service runs apart from the owner service. It has the user,
the groups and the Smack label that the modules need, and no capabilities.

The service listens on the abstract socket `<prefix>.system.drm`. It serves only
the Android apps and the packages with the same prefix. It knows the package from the Smack label that the
kernel gives. One connection is one DRM session, and 16 sessions can be open. The
end of the connection closes the session, so the sessions of a stopped app close.

```rust
use tizenforge_system_drm::{Session, key_system};

let session = Session::open(prefix, key_system::WIDEVINE, |event| {})?;
```

The app gets a license request from the session and sends it to the license
server itself. The service has no network access of its own. For each encrypted
packet, the service returns a handle of the decrypted packet in the TrustZone.
The player of the app takes this handle. The service never gives a key or
decrypted data to an app.

`Session::hdcp` gives the connected and the maximum HDCP level that the module
reports.

The service does not start at boot, and it ends after 10 minutes without a session. While it does not run, a new
connection gives `ConnectionRefused`. A client must then start the app `<prefix>.system.root.drm` and connect again. ATL does
this. After a crash, the open sessions get `Event::Lost`, and the next client starts the service again.

Only the scheme `cenc` (AES-CTR) works. There are no persistent licenses.

The crate `tizenforge-system-drm-server` has the code of the service. It also builds the program
`tizenforge-system-drm-server <prefix> <folder of the installed apps>` for a TV that cannot start the service app, for
example with Tizen 3.0. Root starts this program. It writes its log to stderr, and it runs until a signal. `libcdmbase.so.0`
of Tizen 3.0 uses the old text layout of GCC 4, and the program detects this. On that version, the
folder `/opt/usr/apps/ieme/plugin` of a TV has links to the modules in `/usr/lib`. A firmware image has the modules without
the links, so the check in QEMU finds no key system. On a rooted TV with Tizen 3.0, the program runs, the TV reports Widevine
as supported, and an app finds the key system. No protected stream was tested there.

To test the service with temporary packages, install `.#test-service-root` and
`.#drm-probe`, start `org.tfprobe.system.root.drm` and then `org.tfprobe.drm`. The
probe opens two Widevine sessions, makes two license requests and logs
`probe: DRM passed`. It needs no license server.

## Time

The kernel of the S90C starts the system clock at 1970, although the hardware clock
`/dev/rtc0` keeps the time while the TV is off. Samsung sets the clock only after an
answer from `time.samsungcloudsolution.com`, and it never writes the hardware clock.
The root worker `<prefix>.system.root.time` does both tasks without Samsung.

The list of NTP servers is in the file `time-servers` in the data folder of the owner service. Without this file,
the list is `pool.ntp.org`. The owner service starts the worker at its own start and every 6 hours. The hours also count
while the TV sleeps. With an empty list it does not start the worker, and nothing corrects the clock: Startup sets the clock from the
hardware clock and also sets `set_time`, so `vd-net-config` sends no request to Samsung.

The worker sets the system clock from the hardware clock at its start when the system
clock is before 2026. This needs no network. Then it asks the servers with NTP, in
the order of the list, every 2 to 4 seconds for 60 tries, and then every 60 seconds until one of them answers. Then it ends. An error of one second or more gives a step, and a smaller error goes away
slowly. After the answer the worker logs the error of the hardware clock, and it writes the
hardware clock when the error is more than one second. The hardware clock uses UTC. The
worker does not set the time zone.

Without root, the worker does not run, and nothing can set the hardware clock. When the worker saves no result in two
minutes, the owner service asks the servers itself. It saves the error of the hardware clock in the file `clock-error`,
and [Startup](startup.md) corrects the time with it at the next start of the TV. The time of the running TV does not
change. The service writes the file only when the error changed by 30 seconds or more, or after a week. The file also has the
time of the comparison, and Startup never sets an earlier time. So a hardware clock that lost its time does not give a date
in the past. The worker removes the file before it sets the hardware clock.

`vd-net-config` sets `memory/menu/network/set_time` to 1 and creates `/tmp/time_done` after an
answer from Samsung, and it puts the size of the step in `db/system/timechange_external`. Other programs of
the TV wait for these. The worker sets them too, and `vd-net-config` sends no request
when `set_time` is 1. The secure clock of the TV (`libsecure-clock.so`) sends its own request to
Samsung, and this worker does not change that.

### Set the servers

The user chooses the server in the TizenForge app or enters a host name or an IP address there. Only this app can use
the operation `time.set`, and the other apps get `denied`. Each app can read the list with `time.get`.
A list has 0 to 4 entries. Each entry is a host name or an IPv4 or IPv6 address, without a port.
The service refuses another list with `invalid`.

```rust
let id = service.set_time_servers(&["192.0.2.1".into(), "time.example.com".into()])?;
// In the event loop:
if let Some((id, Response::Time { servers, last })) = service.response(&event) {}
let id = service.time_servers()?;
```

After a saved list, the owner service starts `<prefix>.system.root.time`. A running worker reads
the list again and asks the servers at once. An empty list stops it.

The reply `Response::Time` has the list and `last`, the result of the last synchronization with
this list. `last` has the time of the attempt in seconds since 1970, the server, and the error of the
clock in milliseconds or the error text. The service writes it to `time-sync`. It writes the same
error only once, so `at` is the time of its first occurrence. A new list removes the result.

A MessagePort client sends `op` `time.set` with the text `servers`, which has one entry on each line.
The reply has `result` `time`, the same `servers` text and the text `sync` with three lines: the time,
the server, and `ok <milliseconds>` or `error <text>`. A reply has no `sync` before the first attempt.

The kernel of the S90C refuses `settimeofday` with the error `EFAULT`. It permits the call only to the process names
`net-config`, `vd-net-config`, `time-client`, `ep-boot-manager` and `fastinit`, and only forward. So `date -s` and
`hwclock -s` fail as root. The worker uses `adjtimex` with `ADJ_SETOFFSET`, which has no such check.

On 2026-12-20 a temporary package on the S90C started with the system clock 9 seconds late and the hardware clock
20 seconds early. The service corrected both clocks within 5 seconds.

NTP has no protection against a false server. A false or attacked server can give the TV a wrong time, and a
wrong time can break the certificate checks of the TV. The default uses public servers. So a server in the local network is best.

## Leftover processes

The worker `<prefix>.system.root.reap` ends the processes that an Android app of ATL leaves. AMD sends `SIGKILL` to the
process group of an app when it closes the app. After a crash or a kill for memory, the children of the app can stay.
These are the web engine processes and the programs that the app started with `Runtime.exec`. Their parent is then
init or another leftover.

The Smack label `User::Pkg::<package>` marks each process of an app. A child gets the label of its parent, also
through `exec` and `setsid`, and the app cannot change it. The owner service starts the worker when an Android app ends,
and after its own start when the TV already runs for 5 minutes. The worker reads `/proc` every 10 seconds, and it ends
after 10 seconds or more when no leftover is there. For each
package with the file `shared/res/app/<package>.apk`, that is each Android app, the main process is the process whose parent is launchpad. A process of the
package stays while the main process of its session runs. A process that is a session leader also stays while a main
process of its package runs.

The worker ends the other processes of the package with `SIGKILL`:

- A process in the process group of the ended app ends after 10 seconds, because AMD can still be at work on it.
- A process with its own process group ends after 30 minutes. The log writer and the dex2oat script of ATL have their
  own group, and they end on their own after the app ends. Only one that a copy of the pipe keeps open waits so long.

The worker holds each process with a pidfd, and it checks the start time and the label again before the signal. So a
PID that the kernel gives to another process does not get the signal. The worker runs as uid 5001 with the label
`System::Privileged` and no capabilities. Smack lets this label send a signal to the apps, and uid 5001 limits it to
the processes of the apps. It does not touch the other TizenForge packages or the apps of Samsung. The log has a
line for each process that it ends.

On the S90C on 2026-12-22, the worker ran 0.7 seconds after the end of an Android app, and it ended 10 seconds later. So a
request to end an app also takes about 0.7 seconds longer when the worker does not run.

The reaper also ends an app for the [request `app.close`](client.md#end-an-app). It accepts this only from the owner
service, and only for a process that launchpad started.

## The Home key

When [Startup](home.md#startup) is the Home app of the TV, the service `<prefix>.system.root.keys` opens the Home app that
Startup chose. Without the service, a Home press starts Startup, and Startup starts the chosen app. On each start,
Samsung's AMD plugin makes a synchronous call to WebAppService. The second of two starts close together sometimes
waits 1 second for it. With the service, a Home press sends one launch request to the chosen app, as Startup does.
On the S90C the request took 34 to 47 ms, and a fast second press opened the switcher of the launcher.

The service runs as root. It takes each remote control with `EVIOCGRAB`, and it gives the compositor a uinput copy
with the same name, ID, keys, relative axes and scan codes. The copy sends all events of the remote control except
the Home key. These devices are remote controls:

- A device with the phys `wt61p807/`, for example the IR receiver.
- A device with the name `Smart Control`, `Smart Control 2016`, `Smart Control 2016 Keyboard` or
  `Remote-Input(Keyboard)`.

The device must also have the Home key, code 63. The service does not take Samsung's own uinput devices, because
other services write the keys of the TV to them. It looks for new devices every 2 seconds, so a Bluetooth remote that
connects later works too. Before it takes a device, it waits until no key of the device is down, but not more than 5
seconds. The kernel gives the devices back when the service ends.

Only the compositor and this service read the remote controls on the S90C, so the grab hides no events from other
Samsung services. When the screen is off, that is, `memory/pm/state` is 3 or more, or when the launch request fails,
the copy gets the Home key, and the TV handles it as before.

The service takes the remote controls only while it is on. It is on while all of these are true:

- Startup is the Home app of the TV. The service reads `db/appfw/home_appid` every 2 seconds.
- Samsung Home is not the chosen app in `startup-home`. Samsung Home reads the Home key itself. It needs the value
  `entry_point=smarthub_key`, which the TV adds for a Home press. The TV then starts Startup, and Startup gives the
  value to Samsung Home.
- The file `keys-off` is not in the data folder of the owner service,
  `/opt/usr/home/owner/apps_rw/<prefix>.system/data/`.

When it is off, the service gives the remote controls back within 2 seconds, removes the copies, and waits. So a
change of the Home app of the TV to Samsung Home, for example with `tizenforge home set --tv samsung`, turns
it off. To turn it off and keep Startup, an app can use [`set_option`](client.md#turn-an-option-on-or-off) with
`HomeKey`. You can also create the file as root, for example in TizenForge SSH:

```sh
touch /opt/usr/home/owner/apps_rw/<prefix>.system/data/keys-off
```

Remove the file to turn it on again. The removal of the package `<prefix>.system.root` also removes the service.

The kernel ends a grab when the process that holds it ends, also after a crash or `SIGKILL`, and it releases the keys
of a copy that it removes. So the remote controls go back to the compositor at once when the service stops. On the
S90C, Right reached the compositor 33 ms after `kill -9`. AMD starts the service again after about 1 second. When the
installer lost the `auto-restart` flag, the owner service starts it again after 2 seconds, see
[Services that end](home.md#services-that-end). The next Home press also comes to Startup, and Startup starts the
service again.

A Home press of 3 seconds opens Samsung Home and ends the chosen Home app, see
[A Home app that hangs](home.md#a-home-app-that-hangs). The build
ends the whole process on a panic, so a fault in the service has the same result. The service creates the copy of a
device before it takes the device. When it cannot create the copy, for example without `/dev/uinput`, it does not take
the device and does not try it again until it gives the remote controls back.

Tests on the S90C on 2026-12-21, with keys written to `/dev/input/event1` and to test uinput devices:

- A test device with the name `Smart Control 2016` was taken 2 seconds after it appeared, its Home key opened the
  launcher, and the service let it go when it was removed. A test device `USB Keyboard` was not taken.
- Volume up and down reached the volume app of Samsung. The Source list and then Home gave the same result as
  without the service: the list closed and the launcher showed.
- Power through the copy put the TV into standby, and Power on the IR node in standby woke it. After the start, Home
  opened the launcher.

A Home press that the compositor does not see does not stop the start of another app. Without the service, Home
during the launch screen of an app cancels the start.

## USB devices

The owner service reads the USB devices in `/sys` every 2 seconds. When a gamepad has no driver, it starts the root worker
`<prefix>.system.root.usb`. The worker reads the devices itself, does the work and ends. So no root process waits for a pad. The
owner service starts the worker again after 20 seconds when the pad still has no driver, and then not again until the pad
connects again. The worker adapts the plugin `xinput-pads` of [vetro-plugins](https://github.com/andrearicci93/vetro-plugins).
The add-on [USB Ethernet](https://github.com/TizenForge/addons/blob/main/docs/usb-ethernet.md) uses a USB network adapter.

The kernel driver `xpad` serves the gamepads that use the protocol of an Xbox pad (XInput). It has a fixed list of
makers, so a newer pad can stay without a driver. The interface numbers of a USB device show that it is such a pad:
class `ff` with subclass `5d` and protocol `01` or `81`, or with subclass `47` and protocol `d0`. When a device with
these numbers has no driver in two scans, the worker does these steps:

1. It writes the ID of the device to `/sys/bus/usb/drivers/xpad/new_id`. `xpad` then takes the pad.
2. It takes the other interfaces of the pad away from `xpad`, because each one would be a second pad that never moves.
3. It writes the ID to `remove_id`. The pad keeps its driver until it is disconnected, and the driver keeps no ID.

The worker has no setting. It does not touch a pad that has a
driver, and it does not help a pad that uses another protocol. A pad with a switch for its mode must be in the XInput
mode.

`xpad` makes a usual joystick device. An app then reads it with
[tizenforge-gamepad](https://github.com/TizenForge/platform/blob/main/docs/gamepad.md). The udev rules of the
TV also start the gamepad service of Samsung for each joystick.

### Tests

The unit tests use a copy of the folder structure of `/sys`. On the S90C on 2026-12-22, `xpad` accepted an ID in `new_id`
and removed it with `remove_id`. The owner service of a test package read 20 USB interfaces there, and without a pad it did
not start the worker. No test used a real gamepad.

## Services that the user turned off

The Startup page of the TizenForge app has a switch for each service of an installed app that Startup starts: a service app with the on-boot flag or
the metadata key `http://tizenforge.github.io/metadata/on-boot`, that is not part of the TV firmware, of a Samsung package or of System.
The owner service keeps the app IDs of the services that are off in the file `services-off` in its data folder, one ID in each
line. All services start when the file is missing or damaged.

The first row of the page is "System Service". It stands for all services of System, and its switch does not change, because
TizenForge needs these services. It shows "Running" only when each service of System that starts at boot runs. With the package
of the root helpers, a second row "System Service" with the mark "Root" shows the same for that package.
The other services of TizenForge are below it, then the add-ons, and then the services of other apps. Each part has the order of the names.

The switch is the choice of the user, and the text beside it is what the process does now. The owner service decides the state, and
the page only shows it:

| State | Text | Meaning |
| --- | --- | --- |
| `stopped` | None | The service has no process, and System does not start one. A service of another developer also has this state after its end |
| `starting` | Starting | System starts it, also again after an end |
| `running` | Running | It has a process |
| `stopping` | Stopping | The user turned it off, and the root helper ends it |
| `failed` | Failed | The user wants it, but it does not stay |

A state can have a reason, and the page explains it while the row is selected. `keeps-stopping`: it ended three times in a row soon
after its start, and it did not run for a minute since then. The starts continue, see [Services that end](home.md#services-that-end).
`no-root`: the same, for a service that needs root on a TV where a root helper got none. `until-restart` and `started-by-tv` are for a
service that is off and still runs, see below. The old process of a service can still run when the user turns the service on again.
The owner service does not count this process.

The mark "Root" shows that the package declares a root service in the metadata key `tizenforge.loader.context` of the loader.
An app can also get root in another way, for example through a bug of the TV. So a row without the mark does not prove that the service
has no root.

The worker `<prefix>.system.root.services` runs `pkgcmd -D -t app -n <app ID> --global` as root. The TV then ends the service
within 2 seconds and refuses each start of it, also its own start at boot. `-A` enables the service again, and the owner service
starts it. An update of a package enables its services again. So the owner service compares the TV with the file at its start and
after each change of a package, and lets the worker change the difference. It also enables a service that is not in the file, for
example after `pkgcmd -D` on a computer. The removal of a package removes its services from the file.

The TV ends the service without a terminate request. A root service still gets `SIGTERM` from the loader and then has 5 seconds for its
cleanup. A service in the owner context gets no time.

Startup reads the same file and does not start a service in it. Without the root helpers, a service that the user turned off runs
until the next start of the TV, and its row shows "Running" with the switch off.

A service can also have the on-boot flag in the package database, for example from an installation with root. The TV then starts it
itself, and only root can remove the flag. This matters on a TV that lost root after a firmware update. The page
then tells what to do. An installation of the package over the present one removes the flag and keeps the
data: `tizenforge install --no-autostart <package>`. The service is then off, because the owner service saved the choice before. An
uninstall deletes the data.

A service can have the metadata key `http://tizenforge.github.io/metadata/off-warning` with one line of text, for example about a
protection that ends. The TV then always asks before it turns off this service, and the question shows the text. System uses at
most 120 characters of it.

On the S90C on 2026-12-22, the service disabled a test service of another package at its start and again 2 seconds after an
update of the package. A damaged file enabled it again. The TV gives the package events only with the privilege
`packagemanager.info`, and it refuses a launch request with an empty text.
