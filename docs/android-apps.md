# Android apps

The service installs an Android app on the TV without a computer. An app is one
base APK with or without splits. The root worker `<prefix>.system.root.install` copies
the files, checks their hashes and signatures, builds a TPK with the crate [`tizenforge-apk-wrapper`](https://github.com/TizenForge/apk-wrapper), signs it and installs it with
`pkgcmd`. One job runs at a time. The worker keeps the copies and the TPK in a
root-only work folder. A worker that the service kills during a job leaves these
files. The next worker removes the work folder at the start, before it serves a
new job.

```rust
let id = service.install(&InstallRequest::Install { files: vec![Apk { path, sha256 }], icon: None })?;
// The reply to each request is the state of the job. Poll it until phase.is_final().
let id = service.install(&InstallRequest::Status)?;
if let Some((id, Ok(state))) = service.install_response(&event) {}
```

| Operation | Fields | Allowed caller |
| --- | --- | --- |
| `install.apk` | `path`, `sha256`, optional `icon` | Launcher, `installers`, and an Android app that updates itself |
| `install.remove`, `install.disable`, `install.enable` | `package` | Launcher and `installers` |
| `install.status`, `install.cancel` | `job` for a cancel | All of these |

`install.remove` also removes a Tizen app that the user installed, for example from the Samsung store. The TV must
mark the package as removable, and the package must have a visible app. The other operations accept only Android apps.

A Home question also shows as a job with the action `home`. `install.cancel` has no effect on it.

The site gives the IDs of other callers with the argument `installers` of
`lib.package`. The fields `path` and `sha256` have one line for each APK, in the
same order. The APKs and the icon must be files in the data folder of the
caller. The icon is a PNG of at most 1 MiB and 1024 × 1024 pixels, for an app
whose own icon is an XML file. The service reads the package, version and signer
only from its own copies. A split must have the package, version and signer of
the base APK. An app that needs splits is `unsupported` without them.

The phases of an installation are `queued`, `copying`, `verifying`, `confirming`,
`building`, `installing` and `done` or `failed`. A removal uses `removing`, a disable
or an enable uses `changing`, and `idle` means that no job ran yet. In the phase `confirming` the app
`<prefix>.system.confirm` asks the user. It reads the question from the private
folder of the package, so the caller cannot change the text or the answer.
Back, a change to another app and 120 seconds without an answer are a refusal.
A cancel has no effect after the start of the installation.

| Error | Reason |
| --- | --- |
| `cancelled` | The user refused, or the client cancelled the job |
| `other-signer`, `downgrade` | Android also refuses this update |
| `managed` | Another package contains the same Android app, or a Tizen app has the package name of the APK |
| `incompatible` | The app needs a newer Android or another processor |
| `changed`, `denied` | The file has another hash, or it is not in the folder of the caller. `denied` also means that the package belongs to the TV |
| `unreadable` | The installer has no root and cannot read the file, see [Install without root](#install-without-root) |
| `signature`, `damaged`, `unsupported`, `too-large`, `icon` | The APK or the icon is not valid |
| `no-space`, `no-runtime`, `no-key` | The TV has no space, no ATL package or no signing key |
| `not-installed`, `install-failed`, `remove-failed`, `change-failed` | The package manager of the TV refused the change |
| `no-root` | Direct reply: only the package of the root helpers can do this, and the TV does not have it |
| `unavailable` | The worker did not start, or it ended without a result. `detail` says when another computer uses the SDB connection of the TV |

`busy`, `home` (the app is the Home app), `denied` and `invalid` can also be the
direct reply to a request.

## Install without root

With root the worker `<prefix>.system.root.install` runs `pkgcmd`. Without root the
worker `<prefix>.system.install-user` runs in the owner context and installs the
same package over SDB, the connection that the computer tool also uses. The
package build is the same for both workers. The service starts the root worker
first. When the TV does not have that worker, or when it gets no root access, the service gives the same job to the
SDB worker, and later jobs use the SDB worker until the service starts again. A
request of root, a disable and an enable have no SDB worker.

The SDB worker can read only the files that Smack lets each app read. An APK in the
private data folder of another app gives `unreadable`, before the question to the user.
The caller can then copy the files to its folder `shared/data` and ask again. ATL does this.
No test on the TV shows yet that this folder is readable.

The SDB worker needs the SDB service of the TV on the loopback. The TV serves one
host at a time, and it accepts the loopback only when the Host PC IP has the value
`127.0.0.1`. Developer Mode must be on. The worker reads the vconf key
`db/sdk/develop/ip`, sets it to `127.0.0.1`, connects, and restores the old value
after the job. It also saves the old value in `host-ip` in the data folder, so a
crash does not lose it. The next worker restores it at the start. When the owner
cannot write the key, set the Host PC IP to `127.0.0.1` by hand in Developer Mode.

The worker sends the package to the TV with `sync:`, runs
`shell:0 vd_appinstall <app ID> <remote path>`, and waits for the line
`install completed`. A removal runs `shell:0 vd_appuninstall <app ID>` and waits
for `uninstall completed`. The app ID of a wrapper is its package ID.

The SDB worker signs with the public development keys that the package ships in
`shared/res/tizenforge/sign`. These keys are public. An own key never goes in a
package. An app that the user installed with an own key then does not update over
SDB, because the author is not the same.

The packages need a signature that the TV accepts. With root, put the keys on the
TV once:

```bash
tizenforge lock -- ./tools/install-keys.sh
```

The script converts the files in `TV_SIGN_DIR` and writes them to
`/opt/usr/tizenforge/sign`, which only root can read. A person with root access
to the TV can read the keys.

Disable uses `pkgcmd -D -t app --global`. The app disappears from the app list, and
its package and data stay. With the type `tpk` the app stays in the list. Without
`--global`, `pkgcmd` never ends for a package that all users have.

On 2026-12-19 the signed SmartTube APK (25 MB) took about 17 seconds on the S90C
without the time for the answer: 1 second to copy and verify, 5 seconds to build
the TPK, and 10 to 13 seconds for `pkgcmd`.

On 2026-12-20 the TV restarted while the worker built the package of an F-Droid app.
After the restart, the state was `failed` with `unavailable`, and no part of the app
was installed. A new install of the same app from F-Droid then worked.

`tests/tv/check-install.sh` tests this on the TV with temporary packages, a small APK
and the real package manager. It answers the dialog through a file, so the keys
of the remote need a test by hand.

## Requests of root

Version 0.1.0 of the CLI sends an APK to this service. Later versions make the
package on the computer and do not use it. A root process on
the TV writes the request:

1. It puts the APKs in `D/root/<nonce>/`, where `D` is the data folder of
   `<prefix>.system`. The folder has the mode 700 and the files the mode 600,
   both with the owner root.
2. It writes `D/install.request` with the owner root, the mode 644 and the
   SMACK label `User::Pkg::<prefix>.system`, and renames it into place. The
   lines are `tizenforge-install 1`, `nonce <number>`, one
   `apk <absolute path> <sha256>` line for each APK with the base APK first,
   and an optional `icon <absolute path>`.
3. It starts `<prefix>.system` with `app_launcher -s`.

The service deletes the file and starts a job with the caller `root:<nonce>`
and the rights of the Launcher. A running job keeps the file until its end.
The worker accepts only files of root in `D/root/<nonce>`. This job has no
dialog: only root can write the file, and the person started the command on
the computer. The service ignores a file that does not belong to root. For a
file with an invalid text, it writes a failed job with the error `invalid` and
the caller `root:<nonce>`. The client reads the result from `D/install`: the
lines are the job, the phase, the percent, the Tizen package ID, the label, the
action, the Android package, the version, the caller, the error and the detail.
It then deletes `D/root/<nonce>`.
