# On-boot services and the certificate restriction

Startup starts the on-boot service apps of the installed packages at the
first start after power on. See the step list in [How Startup works](startup.md#the-first-start). This document
explains why the TV needs this step, and what limits it.

## Why Startup starts the services

The application manager of the TV (AMD) starts the on-boot services of a
package about 30 seconds after it starts the Home app. This delay is long for
a service that the Home app needs at once, for example the owner service of
TizenForge System. Startup starts these services itself, so they run from the
first seconds.

Startup reads the installed apps, keeps the service apps that start on boot and
are not preloaded, and launches each one. It skips the [services that the user turned
off](services.md#services-that-the-user-turned-off).

A service starts on boot when the package database has its `on-boot` flag, or when
the app has the metadata key `http://tizenforge.github.io/metadata/on-boot` with
the value `true`. The loader writes this key for each service with `onBoot`. The
installer of the TV, `vd_appinstall`, does not write the `on-boot` flag, so the key
keeps the service in the list after an install without tizenforge. AMD reads only
the flag, so without Startup such a service does not start at boot.

## The certificate restriction

AMD refuses to start a service app of one package for a caller in another
package when the two packages have different certificates. Startup is a normal
app, so AMD applies this rule to it. AMD still starts such a service later,
about 30 seconds after the Home app.

Startup skips the check with the launch type `datacontrol`. See
[The launch type `datacontrol`](#the-launch-type-datacontrol). This launch type
is an internal control of the firmware. If a later firmware removes it, sign
all TizenForge packages with the same certificate. Then AMD permits the
launches of Startup.

### What the TV binary shows

The check is in the AMD library `libamd.so` (seen in version 1.57.26), in the
function `CheckExecutionPermission` of `step_prepare_starting_app.cc`. For a
service app of another package, AMD runs the check unless one of these is true:

- An allow-list in the app properties permits the caller.
- The launch bundle has `__OSP_LAUNCH_TYPE__` with the value `datacontrol`.
- The caller is a platform-signed app.
- The request type is `rpc-port`, `complication` or `bypass`.

In all other cases, AMD compares the certificates of the two packages with
`pkgmgrinfo_pkginfo_compare_app_cert_info`. For different certificates, AMD logs
"The service app could not be executed on another packages" and returns the
error -123.

A second certificate check exists only for a service with the manifest
attribute `permission-type="signature"`. The TizenForge manifests do not set
this attribute, so the TV uses the type `normal` and this second check does not
run.

## Test result for the request type `bypass`

A test on the TV shows that the request type `bypass` does not skip the
certificate check for an owner app. The test app `org.example.bypasstest`
started two stopped Samsung services, `com.samsung.tv.lightweight-node-service`
and `com.samsung.tv.bms-manager`, two ways each.

The plain launch through `app_control` gave `LaunchRejected`. The bypass launch
built a raw bundle with `bundle_create` and
`bundle_add("__AUL_REQUEST_TYPE__", "bypass")`, then called `aul_launch_app`.
The app loaded `libbundle.so.0` and `libaul.so.0` with `dlopen`. The call
returned -14 (`AUL_R_EREJECTED`). The service stayed stopped in both cases.

The result shows that AMD still blocks the launch. The AMD request manager
(`request_manager.cc`) replaces the caller's `__AUL_REQUEST_TYPE__` with an
empty string before it dispatches the request of the owner user. The request
type is therefore empty in `CheckExecutionPermission`. Do not use the `bypass`
request type to start a service of another package.

Findings from the TV binaries:

- No aul client function sets this key. The key name is inside AMD only, not in
  `libaul`. There is no `aul_set_request_type` function.
- The launch bundle is open. A caller can add the key with
  `bundle_add(bundle, "__AUL_REQUEST_TYPE__", "bypass")` before it sends the
  launch request.
- In AMD, `RequestHandler` and `CynaraResponseCallback` of `request_manager.cc`
  replace the key with an empty string before dispatch. The function
  `amd_request_get_request_type_0` reads the key in `CheckExecutionPermission`.
- No binary on the TV sends `bypass`.

The test also found two implementation constraints:

- `app_control_add_extra_data` refuses keys that start with `__AUL_` or
  `__APP_SVC_` and gives error -129. The function `ValidateInternalKey` in
  `libcapi-appfw-app-control.so.0.16.3` does this check. A caller must add
  `__AUL_REQUEST_TYPE__` to a raw bundle, not through `AppControl`. Keys with
  other prefixes, for example `__NO_LOADING_LAUNCH` and
  `__OSP_LAUNCH_TYPE__`, are accepted.
- The `app_main!` macro call must stay in the crate. Without it, the library
  does not export `tizenforge_app_main`, and the loader cannot start the app.

The `rpc-port` value is the request type of a normal rpc-port stub launch. A
caller connects to a service port with `rpc_port_proxy_connect`, and the proxy
library asks AMD to start the stub. A stub decides who can connect, for example
with `rpc_port_stub_set_trusted`. This path is the intended one, but it needs
the service to open a port and the caller to hold the matching privileges.

## The launch type `datacontrol`

`CheckExecutionPermission` skips the certificate check when the launch bundle
has `__OSP_LAUNCH_TYPE__` with the value `datacontrol`. The AMD request manager
does not change this key. `app_control_add_extra_data` accepts this key.

A test on the TV with the app `org.example.bypasstest` sent an `AppControl`
request for the two Samsung services with the extra data
`__NO_LOADING_LAUNCH=enable` and `__OSP_LAUNCH_TYPE__=datacontrol`. Both requests
gave `LaunchResult::None`, and AMD started the service executables `spotifyd`
and `bms-manager`. The services then stopped by their own checks: the Spotify
WGT package is not installed, and Auracast FMS is disabled. The certificate
check did not block these starts.

Startup adds the key to each service launch in `crates/tizenforge-system-startup/src/lib.rs`.
The launch of the Home app does not have the key.

This key is an undocumented internal key. Test a service start from Startup on
a TV after a firmware update. If a firmware removes the key, sign all
TizenForge packages with the same certificate.
