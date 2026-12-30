{
  description = "VS Code, rebuilt in Rust. No AI. No Account.";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { nixpkgs, ... }:
    let
      release = builtins.fromJSON (builtins.readFile ./nix/release.json);
      archs = {
        aarch64-linux = "arm64";
        x86_64-linux = "x64";
      };
      forAllSystems =
        f:
        nixpkgs.lib.genAttrs (builtins.attrNames archs) (
          system: f nixpkgs.legacyPackages.${system} archs.${system} release.hashes.${system}
        );
    in
    {
      packages = forAllSystems (
        pkgs: arch: hash: {
          default = pkgs.stdenv.mkDerivation {
            pname = "rscode";
            inherit (release) version;

            src = pkgs.fetchurl {
              url = "https://github.com/rokartur/rscode/releases/download/v${release.version}/RSCode-${release.version}-linux-${arch}.tar.gz";
              inherit hash;
            };

            nativeBuildInputs = [
              pkgs.autoPatchelfHook
              pkgs.jq
              pkgs.wrapGAppsHook3
            ];

            buildInputs = [
              pkgs.cairo
              pkgs.glib
              pkgs.glib-networking
              pkgs.gtk3
              pkgs.libx11
              pkgs.libxcb
              pkgs.libxkbcommon
              pkgs.openssl
              pkgs.sqlite
              pkgs.stdenv.cc.cc.lib
              pkgs.webkitgtk_4_1
            ];

            runtimeDependencies = [
              pkgs.vulkan-loader
              pkgs.wayland
            ];

            dontStrip = true;
            dontWrapGApps = true;

            postPatch = ''
              jq 'del(.updateUrl)' resources/app/product.json > product.json.new
              mv product.json.new resources/app/product.json
            '';

            installPhase = ''
              runHook preInstall
              mkdir --parents $out/bin $out/lib
              cp --recursive . $out/lib/rscode
              ln --symbolic $out/lib/rscode/bin/rscode $out/bin/rscode
              install -D --mode=644 com.rokartur.rscode.desktop --target-directory=$out/share/applications
              install -D --mode=644 rscode.png --target-directory=$out/share/icons/hicolor/512x512/apps
              runHook postInstall
            '';

            postFixup = ''
              wrapGApp $out/lib/rscode/rscode --suffix PATH : ${pkgs.lib.makeBinPath [ pkgs.curl ]}
            '';

            meta = {
              description = "VS Code, rebuilt in Rust";
              homepage = "https://github.com/rokartur/rscode";
              license = pkgs.lib.licenses.asl20;
              mainProgram = "rscode";
              platforms = builtins.attrNames archs;
              sourceProvenance = [ pkgs.lib.sourceTypes.binaryNativeCode ];
            };
          };
        }
      );
    };
}
