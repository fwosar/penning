{
  description = "Run Windows programs on Linux in separate sandboxes";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
  };

  outputs =
    {
      self,
      nixpkgs,
      crane,
    }:
    let
      pkgs = nixpkgs.legacyPackages.x86_64-linux;

      # nixpkgs gives every umu-run its own /tmp. Wine keeps the wineserver's
      # socket there, so two programs in one prefix would each start a
      # wineserver. A chamber already has its own /tmp, which its programs
      # share.
      umu-launcher = pkgs.umu-launcher.override {
        # Its Vulkan layer does nothing unless a program asks for it.
        extraPkgs = pkgs: [ pkgs.mangohud ];
        steam = pkgs.steam // {
          buildRuntimeEnv = args: pkgs.steam.buildRuntimeEnv (args // { privateTmp = false; });
        };
      };

      # GPUI loads these at startup.
      loaded = [
        pkgs.libxkbcommon
        pkgs.vulkan-loader
        pkgs.wayland
      ];

      craneLib = crane.mkLib pkgs;
      common = {
        pname = "penning";
        version = (pkgs.lib.importTOML ./Cargo.toml).workspace.package.version;
        src = pkgs.lib.fileset.toSource {
          root = ./.;
          fileset = pkgs.lib.fileset.unions [
            ./Cargo.toml
            ./Cargo.lock
            ./crates
            ./data/applications
            ./data/fonts
            ./data/icons
          ];
        };
        strictDeps = true;
        nativeBuildInputs = [
          pkgs.makeWrapper
          pkgs.pkg-config
        ];
        buildInputs = [
          pkgs.aws-lc
          pkgs.fontconfig
          pkgs.freetype
          pkgs.libxkbcommon
          pkgs.wayland
        ];
      };

      # Built separately, so changing Penning doesn't rebuild them.
      dependencies = craneLib.buildDepsOnly common;

      # Needed for building and testing.
      tools = with pkgs; [
        cargo
        clippy
        rustc
        rustfmt

        pkg-config
        fontconfig
        freetype
        libxkbcommon
        wayland

        bubblewrap
        python3
        xdg-dbus-proxy
      ];
    in
    {
      # For the workflow, which caches them.
      packages.x86_64-linux.dependencies = dependencies;

      packages.x86_64-linux.default = craneLib.buildPackage (
        common
        // {
          cargoArtifacts = dependencies;
          # The other tests start sandboxes, which doesn't work in a Nix build.
          cargoTestExtraArgs = "--lib --bins";
          postInstall = ''
            mkdir -p $out/share
            cp -r data/applications data/icons $out/share/
            for program in penning penning-ui; do
              wrapProgram $out/bin/$program --prefix PATH : ${
                pkgs.lib.makeBinPath [
                  pkgs.bubblewrap
                  pkgs.gamescope
                  pkgs.python3
                  pkgs.systemd
                  pkgs.xdg-dbus-proxy
                  umu-launcher
                ]
              }
            done
            wrapProgram $out/bin/penning-ui --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath loaded}
          '';
          meta = {
            description = "Run Windows programs on Linux in separate sandboxes";
            homepage = "https://github.com/fwosar/penning";
            license = pkgs.lib.licenses.gpl3Plus;
            mainProgram = "penning";
            platforms = [ "x86_64-linux" ];
          };
        }
      );

      apps.x86_64-linux.window = {
        type = "app";
        program = "${self.packages.x86_64-linux.default}/bin/penning-ui";
        meta.description = "Penning's window";
      };

      devShells.x86_64-linux.default = pkgs.mkShell {
        packages = tools ++ [
          pkgs.gamescope
          pkgs.rust-analyzer
          umu-launcher
        ];
        LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath loaded;
        RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
      };

      # Leaves out what's only needed to run Windows programs, because it's
      # large.
      devShells.x86_64-linux.ci = pkgs.mkShell { packages = tools; };

      formatter.x86_64-linux = pkgs.nixfmt;
    };
}
