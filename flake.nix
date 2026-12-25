{
  description = "Fullscreen Wayland overlay HUD for Path of Exile 2 powered by Path of Building 2";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs = { self, nixpkgs }:
    let
      supportedSystems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs supportedSystems;
      pkgsFor = system: nixpkgs.legacyPackages.${system};
    in
    {
      packages = forAllSystems (system:
        let
          pkgs = pkgsFor system;
          luajitWithUtf8 = pkgs.luajit.withPackages (ps: [ ps.luautf8 ]);
          luautf8CPath = "${pkgs.luajitPackages.luautf8}/lib/lua/${pkgs.luajit.luaversion}/?.so";
          runtimeDeps = [
            luajitWithUtf8
            pkgs.wl-clipboard
            pkgs.curl
            pkgs.gawk
            pkgs.xdg-utils
          ];
          poe2-pob-overlay = pkgs.rustPlatform.buildRustPackage {
            pname = "poe2-pob-overlay";
            version = "0.5.1";

            src = pkgs.lib.cleanSource ./.;

            cargoLock = {
              lockFile = ./Cargo.lock;
            };

            nativeBuildInputs = with pkgs; [
              pkg-config
              wrapGAppsHook4
            ];

            buildInputs = with pkgs; [
              gtk4
              gtk4-layer-shell
              webp-pixbuf-loader
              luajitWithUtf8
              zlib
            ];

            preCheck = ''
              export HOME="$TMPDIR"
              export XDG_CACHE_HOME="$TMPDIR/.cache"
              export XDG_CONFIG_HOME="$TMPDIR/.config"
              export XDG_DATA_HOME="$TMPDIR/.local/share"
              mkdir -p "$XDG_CACHE_HOME" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME"
            '';

            postInstall = ''
              install -Dm755 packaging/poe2-pob-launch "$out/bin/poe2-pob-launch"
              install -Dm644 lua/pob_bridge.lua "$out/share/poe2-pob-overlay/lua/pob_bridge.lua"
              install -Dm644 lua/json.lua       "$out/share/poe2-pob-overlay/lua/json.lua"
              install -Dm644 LICENSE            "$out/share/licenses/poe2-pob-overlay/LICENSE"

              mkdir -p "$out/share/applications" "$out/share/systemd/user"
              sed "s|^Exec=.*|Exec=$out/bin/poe2-pob-overlay trade-setup|" \
                packaging/poe2-pob-overlay-trade.desktop \
                > "$out/share/applications/poe2-pob-overlay-trade.desktop"

              sed \
                -e "s|^ExecStart=.*|ExecStart=$out/bin/poe2-pob-overlay --follow-game|" \
                packaging/poe2-pob-overlay.service \
                > "$out/share/systemd/user/poe2-pob-overlay.service"
              install -Dm644 packaging/poe2-pob-overlay.path \
                "$out/share/systemd/user/poe2-pob-overlay.path"
            '';

            preFixup = ''
              gappsWrapperArgs+=(
                --set-default POB_MCP_LUAJIT "${luajitWithUtf8}/bin/luajit"
                --set-default POB_MCP_ZLIB_PATH "${pkgs.zlib}/lib/libz.so.1"
                --suffix LUA_CPATH ";" "${luautf8CPath};;"
                --prefix PATH : "${pkgs.lib.makeBinPath runtimeDeps}"
              )
            '';

            meta = with pkgs.lib; {
              description = "Fullscreen Wayland overlay HUD for Path of Exile 2 powered by Path of Building 2";
              homepage = "https://github.com/mak8427/poe2-pob-overlay";
              license = licenses.mit;
              platforms = platforms.linux;
              mainProgram = "poe2-pob-overlay";
            };
          };
        in
        {
          inherit poe2-pob-overlay;
          default = poe2-pob-overlay;
        });

      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = "${self.packages.${system}.default}/bin/poe2-pob-overlay";
        };
      });

      devShells = forAllSystems (system:
        let
          pkgs = pkgsFor system;
          luajitWithUtf8 = pkgs.luajit.withPackages (ps: [ ps.luautf8 ]);
          luautf8CPath = "${pkgs.luajitPackages.luautf8}/lib/lua/${pkgs.luajit.luaversion}/?.so";
        in
        {
          default = pkgs.mkShell {
            inputsFrom = [ self.packages.${system}.default ];

            packages = with pkgs; [
              cargo
              rustc
              rustfmt
              clippy
              pkg-config
              gtk4
              gtk4-layer-shell
              webp-pixbuf-loader
              luajitWithUtf8
              wl-clipboard
              zlib
              curl
              gawk
              xdg-utils
            ];

            POB_MCP_LUAJIT = "${luajitWithUtf8}/bin/luajit";
            POB_MCP_ZLIB_PATH = "${pkgs.zlib}/lib/libz.so.1";
            LUA_CPATH = "${luautf8CPath};;";
          };
        });
    };
}
