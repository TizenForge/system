# Home

The [Client API](client.md) describes the requests of an app.

## Default and rollback

The `home` argument of the package names the default Home app of the site, which is
`<prefix>.launcher` without it. Without Startup, the live Home app of the TV is the only Home value,
and the service saves no Home choice. The TV rejects an app that is not installed, and the service
then keeps the current Home.

After each verified change to an app other than Samsung Home, the service writes the ID of that
app to `home-app` in its data folder. The tile in Samsung Home after a change uses this file,
see [Home watch](#home-watch). When the file is empty or its app is not installed, the service uses
the default Home app.

`tizenforge home set <app ID>` is the only route from the host. It does not update `home-app`.
Run `tizenforge home set com.samsung.tv.csfs` to return to Samsung Home without the service. When
Startup is the Home app of the TV, `tizenforge home set --root <app ID>` writes the choice of Startup
through the root session. Use `tizenforge home set --tv com.samsung.tv.csfs` to remove Startup as
the Home app of the TV.

## Startup

Startup is the app `<prefix>.system.startup` of this package, and it can be the Home app of the TV. It shows the logo
at boot, starts the services early and then opens the Home app that the user chose. [How Startup works](startup.md)
describes it. The choice is in the file `startup-home` in the data folder of the package. The owner service writes this
file, and Startup reads it.

When `HomeApp::current()` gives `<prefix>.system.startup`, the service never changes the Home app of the TV:

- `home.get` gives the app in `startup-home`, or the default Home app of the site when the file is
  missing or damaged.
- `home.launcher` asks the user as before. Then the service writes `startup-home`. No Home worker runs.
- `home.samsung` writes Samsung Home. Startup then opens Samsung Home.
- The removal and the disable of the chosen app give the error `home`, as for the Home app of the TV.

An update of System also ends Startup. On the S90C on 2026-12-22, Startup stayed the Home app of the TV, and the TV started
it again 4 seconds after the update. So the chosen Home app comes to the front after each update of System.

## Home worker

AMD refuses a change of the Home app from the owner user of an app. Two workers can do the change:

- `<prefix>.system.root.home` of the [root helpers](../README.md#root-helpers) goes first and runs as root. The first worker after a TV
  start, or after 900 seconds without a worker, starts the root session through the TV's own `sdbd`. A write through a running
  session does not use `sdbd`. On the S90C, an earlier version of this worker ran as the SDK user. There a cold write took 3.2 to
  3.9 seconds, and a write through a running session took about 0.9 seconds.
- `<prefix>.system.home` does the change without root, because `sdbd` runs commands as the SDK user. The owner service starts it
  when the TV has no root helpers, when their worker ends without an answer, or when it had to undo its change. After a worker without an answer,
  later changes also use it until the service starts again.

The worker without root runs in the owner context and does these steps:

1. It takes the SDB lock and sets the Host PC IP to `127.0.0.1`, as for [an installation without root](android-apps.md#install-without-root).
2. It copies the .NET host of the package and the library `tizenforge-system-home-control` to
   `/home/owner/share/tmp/sdk_tools/tizenforge-system-home`.
3. It runs the library as the SDK user. The library changes Home, checks the result and undoes a change that fails.
4. It reads the result, closes the connection and restores the Host PC IP.

`tizenforge home set` uses the same steps from the computer. The worker without root did not run on a TV yet.

The owner keeps processing messages while a write is pending. Concurrent writes
receive `busy`. The owner checks the worker every 100 ms. It replies to the
client when the worker has exited, because Tizen can reject a new launch while
the previous instance tears down. When the root worker exits without a
reply, the worker without root does the change. The client gets `unavailable` when
that worker also gives no reply. With no worker exit after 15 seconds the service reports
`timeout`, or the worker reply if it has one. The service cannot cancel a worker
that runs. Each worker has its own 15 seconds, so allow 35 seconds for writes without a question in the UI and refresh Home after an error.

`sdbd` serves one host at a time. While tizenforge holds a connection, the worker without root and the start of a root session
fail, and the write gives `unavailable`. An installation over SDB and a Home change over SDB wait for each other.

## A Home app that hangs

AMD accepts the launch of an app that runs but does not answer, for example an app that waits for
itself. The launch result, the Home watch and the start count of Startup thus see no problem. When
Startup is the Home app of the TV and the TV has the root helpers, hold Home on the remote control for 3 seconds. The Home key service
then opens Samsung Home and ends the chosen Home app with `SIGKILL`. The next Home press starts the
chosen app again. The choice does not change, and the Home watch does not count this end: the key service writes the
uptime to `home-escape` in the data folder of the owner service before the signal. The service reads the key state of
the kernel at the end of the 3 seconds, so a lost key release does not open Samsung Home. A short press works as before. Without
Startup, the TV handles Home itself.

The Home key service opens the Home app for one press at a time, and a launch can wait some seconds
for a slow app. The service drops each press that came while a launch ran, so presses in a row do not
open the Home app later over an app that the user opened after them. A hold of Home is never dropped.

## Services that end

The restart manager of AMD starts a service with the `auto-restart` flag again after it ends. On the
S90C on 2026-12-21, AMD started the SSH service again about 1 second after each of 6 kills in 2
minutes, for the root process and for the owner process. But the installer of the TV can lose the
flag, and then AMD does not start the service. AMD also gives no event for the end of a service. So
the owner service opens a pidfd of each service, and the kernel then reports the end at once. Each
minute it looks for services that have no pidfd yet or do not run. The check covers the services of the
installed TizenForge packages, which are the packages with an ID that starts with `<prefix>.`. It
starts a service again when the service is not preloaded, starts at boot and has the `auto-restart`
flag in the package database. The installer of the TV can lose both flags. Then the service counts
the metadata key `http://tizenforge.github.io/metadata/on-boot` of the loader as both flags.

The first restart comes 2 seconds after the end. Each end before 10 minutes of run time doubles the
wait, up to 10 minutes, so a service that crashes at once does not start in a hard loop. A run of 10
minutes or an update of the package resets the wait. The service also checks all these services 90
seconds after its own start, because a service can end while the owner service does not run. Nothing
in the package starts the owner service again, but the next Home press that comes to Startup starts
it.

On the S90C, the end of the root process of a service with the `root` context also ends its owner
process, so AMD reports the end. This was measured on 2026-12-21.

## Home watch

The owner service watches the current Home app, unless it is Samsung Home. With Startup it watches
the chosen app, and the fallback gives Samsung Home to Startup as the choice.
Tizen does not start a Home app again after a crash, so the service opens it again
after three seconds. After three quick ends in a row the service selects Samsung
Home and opens it. An end is quick when the app ran for less than 60 seconds. A longer run or an update of
the app sets the count back to zero. It opens no Home app while another app is in the foreground.
The service tries the change at most three times, with 60 seconds between the attempts.

The launcher and the TizenForge app can make each app with a window the Home app, for example a player. The user can leave such an app, so
its end is not a crash. When it ends and no other app is in front, the service opens the launcher after three seconds,
or Samsung Home without a launcher. The choice does not change, and the end does not count. The file `home-plain` in
the data folder has the ID of this app. An app that selected itself is a launcher, and the service opens it again.

Tizen can also end the Home app before the service starts, for example when the app crashes early
in the boot. The service does not see that end. So at its start the service checks the Home app.
When an app other than Samsung Home is the current Home, the screen is on, and the app does not run, the
service counts one quick end and opens the app again. So a Home app that crashes at every boot also
reaches Samsung Home without a computer.

With Startup the service skips this check, because Startup opens the Home app at boot later and has its
own fallback. But Startup can crash before its fallback counts the start, for example in the loader. So
when the service starts less than 5 minutes after the boot, it checks the screen about 60 seconds after
the boot, and at least 15 seconds after its own start. When the screen is on and no app other than Startup
and the TV picture is in front, it opens the chosen Home app. When 30 seconds later still no app is in
front, it opens Samsung Home. This does not change the choice.

When the user removes the Home app, Tizen selects Samsung Home itself. This was measured on the S90C
on 2026-12-20.

`home_fallback` in the status reply stays set while Samsung Home stays selected.
A launcher can show it as a notice. Tizen reports the end of an app without a reason,
so a normal exit soon after the start counts too. An end does not count in standby, or when another tool
starts the app again within three seconds. The service cannot
detect a Home app that runs but shows no frame.

With the root helpers, after each change to Samsung Home, the service adds the Home app that the change replaced to the app bar
of Samsung Home. So the user can open it again while the TV has no network. The root worker runs
the unchanged Samsung `app_launcher` with a fixed command, `app_launcher -s
com.samsung.tv.home.media addToHomeType app addToHomeId <Home app>`. The owner
service gives the ID of the installed app that was the Home app. When it cannot read that app, it
gives the app in `home-app`. AMD refuses this launch from an app of another
package, but not from a root process that no package owns, so the worker starts the command in a
new session with `setsid`. Samsung Home shows the new tile in move mode, which OK, Back or Home
ends. Nothing happens if the tile exists. A failure only gives a log line, because the change of
Home matters more.
