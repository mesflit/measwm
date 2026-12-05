{
  description = "measwm: a scrolling Wayland compositor with its own bar and app menu";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";

  outputs =
    { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
      inherit (pkgs) lib;

      measwm = pkgs.rustPlatform.buildRustPackage {
        pname = "measwm";
        version = (lib.importTOML ./Cargo.toml).package.version;
        src = lib.fileset.toSource {
          root = ./.;
          fileset = lib.fileset.unions [
            ./Cargo.toml
            ./Cargo.lock
            ./src
            ./resources
          ];
        };
        cargoLock.lockFile = ./Cargo.lock;
        nativeBuildInputs = [ pkgs.pkg-config ];
        buildInputs = with pkgs; [
          udev
          libinput
          seatd
          libgbm
          libdrm
          libxkbcommon
        ];
        # EGL and fonts are found at run time
        postFixup = ''
          patchelf --add-rpath ${
            lib.makeLibraryPath [
              pkgs.libglvnd
              pkgs.wayland
            ]
          } $out/bin/measwm
        '';
        postInstall = ''
          install -Dm644 resources/measwm.desktop $out/share/wayland-sessions/measwm.desktop
          install -Dm644 resources/measwm-portals.conf $out/share/xdg-desktop-portal/measwm-portals.conf
        '';
        meta = {
          description = "A scrolling Wayland compositor with its own bar and app menu";
          license = lib.licenses.gpl3Plus;
          mainProgram = "measwm";
          platforms = [ system ];
        };
      };

      # The files a Debian package ships, for Mesale OS (mesflit/mesaleos):
      # the binary looks for its libraries where Debian keeps them.
      tree = pkgs.runCommand "measwm-tree" { nativeBuildInputs = [ pkgs.patchelf ]; } ''
        install -Dm755 ${measwm}/bin/measwm $out/usr/bin/measwm
        patchelf --set-interpreter /lib64/ld-linux-x86-64.so.2 --remove-rpath $out/usr/bin/measwm
        install -Dm644 ${./resources/measwm.desktop} $out/usr/share/wayland-sessions/measwm.desktop
        install -Dm644 ${./resources/measwm-portals.conf} $out/usr/share/xdg-desktop-portal/measwm-portals.conf
        # xwayland-satellite is not in Debian: it comes along, made for Debian's
        # libraries; Xwayland itself is Debian's (the xwayland package).
        install -Dm755 ${pkgs.xwayland-satellite}/bin/.xwayland-satellite-wrapped $out/usr/lib/measwm/xwayland-satellite
        patchelf --set-interpreter /lib64/ld-linux-x86-64.so.2 --remove-rpath $out/usr/lib/measwm/xwayland-satellite
        install -Dm644 ${pkgs.xwayland-satellite.src}/LICENSE $out/usr/share/doc/measwm/xwayland-satellite.copyright
        install -Dm755 ${./resources/measwm-tray} $out/usr/lib/measwm/measwm-tray
        install -Dm644 ${./resources/default-config.kdl} $out/usr/share/doc/measwm/config.kdl
        install -Dm644 ${./README.md} $out/usr/share/doc/measwm/README.md
        install -Dm644 ${./LICENSE} $out/usr/share/doc/measwm/copyright
      '';
    in
    {
      packages.${system} = {
        inherit measwm tree;
        default = measwm;
      };
      apps.${system}.default = {
        type = "app";
        program = lib.getExe measwm;
      };
      checks.${system} = { inherit measwm tree; };
      formatter.${system} = pkgs.nixfmt-rfc-style;
    };
}
