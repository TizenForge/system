{
  description = "TizenForge System: start the TV with your Home app and install Android apps";

  inputs = {
    loader.url = "git+https://github.com/TizenForge/loader.git";
    platform = {
      url = "git+https://github.com/TizenForge/platform.git";
      inputs.loader.follows = "loader";
    };
  };

  outputs =
    {
      self,
      loader,
      platform,
    }:
    let
      pkgs = loader.inputs.nixpkgs.legacyPackages.x86_64-linux;
      fonts = pkgs.runCommand "system-fonts" { } ''
        install -Dm444 -t $out ${pkgs.lexend}/share/fonts/truetype/lexend/deca/LexendDeca-{Regular,SemiBold}.ttf
      '';
      confirmApp = loader.lib.nativeApp {
        workspace = ./.;
        package = "tizenforge-system-confirm";
        inherit platform;
        repository = "https://github.com/TizenForge/system";
        prefix = "io.github.tizenforge";
        id = "confirm";
        name = "System";
      };
      settingsApp = loader.lib.nativeApp {
        workspace = ./.;
        package = "tizenforge-system-settings";
        inherit platform;
        repository = "https://github.com/TizenForge/system";
        prefix = "io.github.tizenforge";
        id = "settings";
        name = "TizenForge";
      };
      # Startup has its own library, so that the Home app of the TV stays small.
      startupApp = home: loader.lib.nativeApp {
        workspace = ./.;
        package = "tizenforge-system-startup";
        inherit platform;
        repository = "https://github.com/TizenForge/system";
        prefix = "io.github.tizenforge";
        id = "startup";
        name = "TizenForge Startup";
        env.TF_SYSTEM_HOME = home;
      };
      package =
        { prefix, home ? "${prefix}.launcher", installers ? [ ], autostart ? true, checkWorker ? false }:
        let
          owner = {
            appId = "${prefix}.system";
            name = "TizenForge System";
            context = "owner";
            onBoot = autostart;
            autoRestart = autostart;
            # An app finds the service by this key, because the prefix depends on the site.
            metadata."http://tizenforge.github.io/metadata/system" = "1";
          };
          worker = {
            appId = "${prefix}.system.home";
            name = "System Home";
            context = "sdk";
          };
          # The owner service or a client starts these entries when there is work.
          onDemand = entry: name: context: {
            appId = "${prefix}.system.${entry}";
            inherit name context;
            service = true;
            shared = true;
            library = "libtizenforge_system_service.so";
          };
          atBoot = entry: name: context: onDemand entry name context // {
            onBoot = autostart;
            autoRestart = autostart;
          };
          installer = onDemand "install" "System Installer" "root";
          # The content decryption modules need the user and the groups of the web browser of the TV.
          drm = onDemand "drm" "System DRM"
            "exact:uid=5001;gid=100;groups=audio,video,display,priv_internet,priv_tee_client;caps=;smack=System::Privileged";
          # Only root can set the clock.
          time = onDemand "time" "System Time" "root";
          # Smack lets System::Privileged signal the processes of the Android apps, and uid 5001 limits it to them.
          reap = onDemand "reap" "System Reaper" "exact:uid=5001;gid=100;groups=;caps=;smack=System::Privileged";
          # Only root can take the remote controls with EVIOCGRAB and create uinput devices.
          keys = atBoot "keys" "System Keys" "root";
          # Only root can give a USB driver a new ID.
          usb = onDemand "usb" "System USB" "root";
          # The TV starts another app of the package in place of the first entry, so nothing starts this one.
          first = onDemand "first" "System Package" "owner";
          # Only root can disable and enable a service of another package.
          services = onDemand "services" "System Services" "root";
          # The dialog has its own library, so that the service does not load Slint.
          confirm = {
            appId = "${prefix}.system.confirm";
            name = "System";
            nodisplay = true;
            library = "${confirmApp.native}/libtizenforge_system_confirm.so";
          };
          settings = {
            appId = "${prefix}.system.settings";
            name = "TizenForge";
            icon = "tizenforge.png";
            # The app list must not show a second TizenForge app during the smoke test.
            nodisplay = checkWorker;
            library = "${settingsApp.native}/libtizenforge_system_settings.so";
            metadata."http://samsung.com/tv/metadata/use.network" = "false";
          };
          # tizenforge home set makes this app the Home app of the TV. It opens the Home app that the user chose.
          startup = {
            appId = "${prefix}.system.startup";
            name = "TizenForge Startup";
            nodisplay = true;
            splashScreen = false;
            library = "${(startupApp home).native}/libtizenforge_system_startup.so";
            # AMD shows a network error for a Home app that uses the network, and the WiFi connects later.
            metadata."http://samsung.com/tv/metadata/use.network" = "false";
          };
          # nativeApp lists the main entry last.
          main = if autostart then owner else worker;
          extra = if autostart then worker else owner;
        in
        loader.lib.nativeApp (main // {
          workspace = ./.;
          package = "tizenforge-system-service";
          inherit platform;
          id = "system";
          repository = "https://github.com/TizenForge/system";
          licenses = {
            "vetro-plugins-LICENSE.txt" = ./crates/tizenforge-system-root/LICENSE-vetro-plugins;
            "THIRD-PARTY-confirm.txt" = "${confirmApp.licenseFolder}/THIRD-PARTY.txt";
            "THIRD-PARTY-settings.txt" = "${settingsApp.licenseFolder}/THIRD-PARTY.txt";
            "THIRD-PARTY-startup.txt" = "${(startupApp home).licenseFolder}/THIRD-PARTY.txt";
            "LexendDeca-OFL.txt" = "${pkgs.lexend.src}/OFL.txt";
          };
          extraFiles = [
            {
              source = fonts;
              target = "res/app/fonts";
            }
            # A 16:9 banner is the tile of the app. The launcher finds the square icon beside it.
            {
              source = ./crates/tizenforge-system-settings/banner.png;
              target = "shared/res/tizenforge.png";
            }
            {
              source = ./crates/tizenforge-system-settings/icon.png;
              target = "shared/res/tizenforge-icon.png";
            }
          ];
          env = {
            TF_SYSTEM_HOME = home;
            TF_SYSTEM_INSTALLERS = builtins.concatStringsSep "," installers;
          } // (if checkWorker then { TF_SYSTEM_CHECK = "1"; } else { });
          service = true;
          # packagemanager.info: an update of a package enables a service that the user turned off.
          # internet: without root, the owner service asks the time servers.
          privileges = [ "appmanager.launch" "packagemanager.info" "internet" ];
          extraApps = [ first startup confirm settings installer drm time reap keys usb services (extra // {
            service = true;
            shared = true;
            library = "libtizenforge_system_service.so";
          }) ];
          inherit prefix;
        });
      probe = id: loader.lib.nativeApp {
        workspace = ./.;
        package = "tizenforge-system-probes";
        inherit platform;
        prefix = "org.tfprobe";
        inherit id;
        name = "System IPC check";
        service = true;
      };
      installProbe = loader.lib.nativeApp {
        workspace = ./.;
        package = "tizenforge-system-probes";
        inherit platform;
        prefix = "org.tfprobe";
        id = "launcher";
        name = "System installer check";
        service = true;
        env.TF_INSTALL_PROBE = "1";
      };
      drmProbe = loader.lib.nativeApp {
        workspace = ./.;
        package = "tizenforge-system-probes";
        inherit platform;
        prefix = "org.tfprobe";
        id = "drm";
        name = "System DRM check";
        service = true;
        env.TF_DRM_PROBE = "1";
      };
      app = package { prefix = "io.github.tizenforge"; };
    in
    {
      lib.package = package;
      lib.client = ./crates/tizenforge-system-client;
      packages.x86_64-linux = {
        default = app;
        test-service = package {
          prefix = "org.tfprobe";
          autostart = false;
          checkWorker = true;
        };
        probe = probe "checks";
        install-probe = installProbe;
        drm-probe = drmProbe;
        launcher-probe = probe "launcher";
        inherit (app) debug;
      };
      checks.x86_64-linux = app.checks;
      apps.x86_64-linux = app.apps;
      devShells.x86_64-linux.default = loader.devShells.x86_64-linux.default;
      formatter.x86_64-linux = loader.formatter.x86_64-linux;
    };
}
