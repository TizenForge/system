# How Startup works

This page describes the work of Startup at each start. Startup is the app `<prefix>.system.startup`, a hidden UI app with the `owner` context in the package of System. Make it the Home app of the TV with `tizenforge home set`.

The TV opens the Home app at the end of its start, and again at each press of the Home key. The app stays in memory, so a press of the Home key does not start a new process.

## The first start

At the first start after power on, Startup does these steps:

1. It shows the logo on black in a window. The window gets its frame through TBM, so the app needs no OpenGL.
2. If the clock of the TV shows a time before 2026, Startup reads the hardware clock. `vd-net-config` then sets the clock to that time. Without root the hardware clock can be wrong, so Startup also applies its [saved error](services.md#time). The clock is thus correct before the network time comes, about 20 seconds later.
3. It starts the on-boot services of the packages that the user installed, also those of System. It skips the [services that the user turned off](services.md#services-that-the-user-turned-off). Without this step, the TV starts them about 30 seconds after the Home app. [On-boot services](on-boot-services.md) explains this step.
4. When the logo is visible, it opens the chosen Home app. If the TV does not report the visible window in 2 seconds, Startup opens the Home app anyway. The compositor changes from the logo to that app. When the app covers the window, Startup removes the window. If the app does not cover it in 15 seconds, Startup removes it anyway. The Home key service can open the Home app during the logo, for example when the user presses Home. Startup then removes the window at once.

## The chosen Home app

The chosen Home app is in the file `startup-home` in the data folder of the package. The owner service writes it after the user chose an app, and Startup reads it at each Home press. Apps of other packages cannot read or write this folder. The default is `<prefix>.launcher`, and the `home` argument of the package names another default.

A setup with root makes Startup the app of the boot before it can change the Home key. While the Home key still opens Samsung Home, Startup
also opens Samsung Home, and not the chosen app. It shows the logo and starts the services as usual.

If AMD refuses the launch of the chosen app, Startup opens Samsung Home. AMD can refuse one launch of many fast launches of the same app, for example when the user presses Home again and again. So a refusal opens Samsung Home only when no other launch of that app waits for its result, and no launch of that app passed in the last 10 seconds.

## The Home key service

The root service `<prefix>.system.root.keys` opens the chosen Home app on the Home key without Startup, because two starts in a row are sometimes 1 second slow. A Home press that comes to Startup can thus mean that this service ended. AMD on the S90C does not start it again, so Startup starts it again when it is installed and does not run. Startup does the same for the owner service `<prefix>.system`. The owner service starts the other services of the TizenForge packages again, see [Services that end](home.md#services-that-end).

## A Home app that hangs

AMD accepts a launch of an app that runs but does not answer. A launch result thus cannot show a Home app that hangs, and a start of Startup counts as good when AMD accepts the launch of the Home app. With the root helpers, the way out is on the remote control: hold Home for 3 seconds. [A Home app that hangs](home.md#a-home-app-that-hangs) describes this.

## Start loop protection

Startup protects the TV against a start loop. The file `boot-unfinished` in the data folder exists while the work of the first start runs. If a boot finds it, the work crashed at the boot before, and this boot does not do the work. A crash and a power cut during the logo thus skip only the next boot, and the boot after it does the work again. Without this work, the TV shows no logo, and AMD starts the services about 30 seconds later.

If two starts in one power cycle do not open the Home app, the next start opens Samsung Home once. The next Home press tries the chosen Home app again. Startup can also crash before it counts the start, for example in the loader. For this case, the owner service checks the screen about 60 seconds after the boot. When no app is in front, it opens the chosen Home app, and 30 seconds later Samsung Home if still no app is in front.
