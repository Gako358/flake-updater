{
  pkgs,
  lib,
  self,
  nixosTest,
  desktop,
}:
let
  # Cosmic's preset checkout has no `settings.configuration`, so the daemon
  # matches the host name (the test node's default, "machine") instead of
  # the "testhost" name the other two desktops get through interactive setup.
  configurationName = if desktop == "cosmic" then "machine" else "testhost";

  # A self-contained fixture flake reused from tests/vm.nix; the checkouts
  # are created at VM runtime by cloning the bare mirror, so they are real
  # git checkouts, not store symlinks.
  fixtureMirror =
    pkgs.runCommand "flake-updater-vm-${desktop}-fixture-mirror" { nativeBuildInputs = [ pkgs.git ]; }
      ''
        set -e
        export HOME=$TMPDIR
        mkdir -p $out
        git init -q --bare "$out/mirror.git"
        git clone -q "$out/mirror.git" repo
        cd repo
        git config user.email test@example.com
        git config user.name test
        cp ${pkgs.pkgsStatic.busybox}/bin/busybox busybox
        chmod +x busybox
        cat > flake.nix <<'EOF'
        {
          outputs = _: {
              nixosConfigurations.${configurationName}.config.system.build.toplevel = derivation {
                name = "fake-toplevel";
                system = "x86_64-linux";
                # A static busybox committed next to this flake.nix (see
                # `busybox` above) carries real Nix context, so the
                # sandbox can stay on.
                builder = "''${./busybox}";
                args = [
                  "sh"
                  "-c"
                  "''${./busybox} mkdir -p $out/bin && : > $out/activate && : > $out/init-interface-version && : > $out/nixos-version && ''${./busybox} printf x86_64-linux > $out/system && ''${./busybox} printf '#!/bin/sh\\nexit 0\\n' > $out/bin/switch-to-configuration && ''${./busybox} chmod +x $out/bin/switch-to-configuration"
                ];
              };
            };
        }
        EOF
        git add flake.nix busybox
        git commit -q -m initial
        git push -q origin HEAD:main
        git -C "$out/mirror.git" symbolic-ref HEAD refs/heads/main
      '';

  desktopModule =
    if desktop == "gnome" then
      {
        services = {
          xserver.enable = true;
          displayManager = {
            gdm.enable = true;
            autoLogin = {
              enable = true;
              user = "alice";
            };
          };
          desktopManager.gnome.enable = true;
        };
      }
    else if desktop == "cosmic" then
      {
        services = {
          desktopManager.cosmic.enable = true;
          displayManager = {
            cosmic-greeter.enable = true;
            autoLogin = {
              enable = true;
              user = "alice";
            };
          };
        };
      }
    else if desktop == "hyprland" then
      {
        programs.hyprland.enable = true;
        services.getty.autologinUser = "alice";
        environment = {
          loginShellInit = ''
            if [ -z "$WAYLAND_DISPLAY" ] && [ "$(tty)" = "/dev/tty1" ]; then
              exec Hyprland
            fi
          '';
          systemPackages = [ pkgs.polkit_gnome ];
        };
        systemd.user.services.polkit-gnome-authentication-agent-1 = {
          description = "polkit-gnome authentication agent";
          serviceConfig.ExecStart = "${pkgs.polkit_gnome}/libexec/polkit-gnome-authentication-agent-1";
        };
      }
    else
      throw "tests/vm-desktop.nix: unknown desktop ${desktop}";

  # Its own unit, ordered before the daemon, so the first Notify is not
  # missed.
  notifyWatchModule = lib.optionalAttrs (desktop == "gnome" || desktop == "cosmic") {
    systemd.user.services.flake-updater-notify-watch = {
      description = "records desktop notifications for the test";
      before = [ "flake-updater.service" ];
      wantedBy = [ "default.target" ];
      serviceConfig = {
        ExecStart = ''${pkgs.dbus}/bin/dbus-monitor --session "interface='org.freedesktop.Notifications',member='Notify'"'';
        StandardOutput = "append:/tmp/notify.log";
      };
    };
  };
in
nixosTest {
  name = "flake-updater-vm-${desktop}";

  nodes.machine = _: {
    imports = [
      self.nixosModules.default
      desktopModule
    ]
    ++ lib.optional (desktop == "gnome" || desktop == "cosmic") notifyWatchModule;

    # grub-install fails against the virtio test disk; see
    # nixos/tests/switch-test.nix.
    boot.loader.grub.enable = false;

    virtualisation = {
      # A writable store image avoids the 9p-shared store's ownership,
      # which fails the helper's root-owned checks.
      useNixStoreImage = true;
      writableStore = true;
      # Killed by signal 9 at the default 1024M/1 core.
      memorySize = 6144;
      cores = 2;
      # flake.nix's embedded store paths are compressed inside git
      # blobs, invisible to the reference scanner.
      additionalPaths = [ fixtureMirror ];
      qemu.options = [
        "-vga none"
        "-device virtio-gpu-pci"
      ];
    };

    # GNOME and COSMIC authorize alice unattended, since neither exercises
    # the password flow; Hyprland deliberately keeps no agent registered
    # here, to exercise NoAgent and the panel's own typed-password prompt.
    security.polkit.extraConfig = lib.mkIf (desktop != "hyprland") ''
      polkit.addRule(function(action, subject) {
        if (action.id.indexOf("io.github.gako358.FlakeUpdater.") != 0) {
          return null;
        }
        if (subject.user == "alice") {
          return polkit.Result.YES;
        }
        return null;
      });
    '';

    environment.systemPackages = [
      pkgs.git
      pkgs.dbus
    ];

    users.users.alice = {
      isNormalUser = true;
      uid = 1000;
      extraGroups = [ "wheel" ];
      # A real, typed password for the Hyprland password-prompt subtests;
      # the test's polkit rule does not answer for alice there.
      password = "alice";
    };

    # A writable, alice-owned mirror copied out of the (read-only) store,
    # for alice's checkout and the Hyprland push subtest.
    systemd.services.flake-updater-vm-fixture = {
      wantedBy = [ "multi-user.target" ];
      # On Cosmic, alice's preset checkout must exist before her autologin
      # session (and the daemon it starts) can see it; the other desktops
      # discover the checkout themselves and tolerate it arriving later.
      before = [
        "multi-user.target"
      ]
      ++ lib.optional (desktop == "cosmic") "systemd-user-sessions.service";
      path = [ pkgs.git ];
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
      };
      script = ''
        rm -rf /var/lib/flake-updater-fixture
        mkdir -p /var/lib/flake-updater-fixture
        cp -r ${fixtureMirror}/mirror.git /var/lib/flake-updater-fixture/mirror.git
        chmod -R u+w /var/lib/flake-updater-fixture/mirror.git
        rm -rf /home/alice/dotfiles
        git clone -q /var/lib/flake-updater-fixture/mirror.git /home/alice/dotfiles
        chown -R alice:users /home/alice/dotfiles
        chown -R alice:users /var/lib/flake-updater-fixture/mirror.git
      ''
      + lib.optionalString (desktop == "hyprland") ''
        # Hyprland's standard exec-once, so systemd --user gets
        # HYPRLAND_INSTANCE_SIGNATURE, which desktop() detection needs.
        mkdir -p /home/alice/.config/hypr
        echo 'exec-once = ${pkgs.dbus}/bin/dbus-update-activation-environment --systemd --all' \
          > /home/alice/.config/hypr/hyprland.conf
        chown -R alice:users /home/alice/.config
      '';
    };

    services.flake-updater = {
      enable = true;
    }
    // lib.optionalAttrs (desktop == "cosmic") {
      settings.checkout = "/home/alice/dotfiles";
    }
    // lib.optionalAttrs (desktop == "hyprland") {
      settings.theme.cardBackground = "#123456";
    };
  };

  testScript = ''
    def run_as(user, cmd):
        return f"su - {user} -c 'XDG_RUNTIME_DIR=/run/user/$(id -u) {cmd}'"

    machine.wait_for_unit("multi-user.target")
    try:
        machine.wait_for_unit("flake-updater-vm-fixture.service")
    except Exception:
        _, journal = machine.execute(
            "journalctl -u flake-updater-vm-fixture.service --no-pager -n 200 2>&1"
        )
        assert False, journal
    # Without lingering, logind can stop alice's user manager mid-test.
    machine.succeed("loginctl enable-linger alice")
    # A real NixOS boot never sets this profile for a VM test machine
    # (tests/vm.nix seeds it the same way); the helper's record_rollback
    # needs it to resolve.
    machine.succeed("nix-env -p /nix/var/nix/profiles/system --set /run/current-system")
  ''
  + (
    if desktop == "cosmic" then
      ''
        machine.wait_for_unit("graphical.target", timeout=120)
      ''
    else if desktop == "gnome" then
      ''
        # The session bus is not ready the instant gdm starts.
        machine.wait_for_unit("display-manager.service", timeout=120)
        try:
            machine.wait_for_file("/run/user/1000/wayland-0", timeout=120)
        except Exception:
            _, output = machine.execute("ls -la /run/user/1000/ 2>&1")
            _, journal = machine.execute(
                "journalctl -u display-manager.service --no-pager -n 100 2>&1"
            )
            assert False, output + "\n---\n" + journal
        # wait_for_unit(unit, user) does not retry a missing user bus; wait
        # for its socket first.
        machine.wait_until_succeeds("test -S /run/user/1000/bus", timeout=60)
        machine.wait_for_unit("default.target", "alice", timeout=120)
      ''
    else
      ''
        # wait_for_unit(unit, user) does not retry a missing user bus; wait
        # for its socket first.
        machine.wait_until_succeeds("test -S /run/user/1000/bus", timeout=60)
        machine.wait_for_unit("default.target", "alice")
      ''
  )
  + ''
    machine.wait_until_succeeds(
        run_as("alice", "systemctl --user is-active flake-updater.service"), timeout=60
    )
  ''
  + lib.optionalString (desktop != "cosmic") ''
    with subtest("setup offers the discovered test folder"):
        try:
            machine.wait_until_succeeds(
                run_as("alice", "flake-updater status --json")
                + " | grep -q /home/alice/dotfiles",
                timeout=60,
            )
        except Exception:
            _, output = machine.execute(run_as("alice", "flake-updater status --json"))
            _, listing = machine.execute("ls -la /home/alice/dotfiles; cat /home/alice/dotfiles/flake.nix")
            assert False, output + "\n---\n" + listing
  ''
  + lib.optionalString (desktop == "gnome") ''
    import time

    with subtest("a setup notification was sent, and `flake-updater show` opens the app"):
        # notify.log is subscribed before the daemon starts, so the one
        # Notify sent while setup is still open (and the popup held) is
        # not missed; it must be checked before setup is answered, since
        # answering it releases the held popup.
        try:
            machine.wait_until_succeeds("grep -q Notify /tmp/notify.log", timeout=90)
        except Exception:
            _, output = machine.execute(run_as("alice", "flake-updater status --json"))
            _, notify_log = machine.execute("cat /tmp/notify.log 2>&1")
            assert False, output + "\n---\n" + notify_log
        # Leaves the overview, so `show`'s window is what the screenshot
        # sees.
        machine.send_key("esc")
        # No notification-server UI to click headlessly; `show` is the
        # same Action::Show effect a click would invoke.
        machine.succeed(run_as("alice", "flake-updater show"))
        machine.wait_until_succeeds(
            run_as("alice", "busctl --user list") + " | grep -q io.github.gako358.FlakeUpdater"
        )
        # The Escape above can come before the overview has settled, so it
        # is still open here. One more Escape closes it if so; if it was
        # already closed, this Escape instead hides the app's own window,
        # so `show` and wait for it again. Done once, here, so every later
        # GNOME screenshot keeps the overview closed and the app window
        # focused for Ctrl+H.
        machine.send_key("esc")
        machine.succeed(run_as("alice", "flake-updater show"))
        machine.wait_until_succeeds(
            run_as("alice", "busctl --user list") + " | grep -q io.github.gako358.FlakeUpdater"
        )
        time.sleep(10)
        machine.screenshot("gtk-setup")
  ''
  + lib.optionalString (desktop == "gnome") ''
    with subtest("the discovered folder is chosen and the configuration is ready"):
        machine.succeed(
            run_as(
                "alice",
                'flake-updater setup --configuration testhost -- /home/alice/dotfiles',
            )
        )
        machine.wait_until_succeeds(
            run_as("alice", "flake-updater status --json")
            + ' | grep -Eq ".phase.:.(idle|available|blocked)."'
        )

    with subtest("an update is reviewed, then installed"):
        try:
            machine.wait_until_succeeds(
                run_as("alice", "flake-updater status --json")
                + ' | grep -q "checking.:false"'
                + " && "
                + run_as("alice", "flake-updater status --json")
                + ' | grep -qv "remote_revision.:null"',
                timeout=90,
            )
        except Exception:
            _, output = machine.execute(run_as("alice", "flake-updater status --json"))
            assert False, output

        machine.succeed(run_as("alice", "flake-updater invoke update"))
        try:
            machine.wait_until_succeeds(
                run_as("alice", "flake-updater status --json")
                + ' | grep -q ".phase.:.ready."',
                timeout=90,
            )
        except Exception:
            _, output = machine.execute(run_as("alice", "flake-updater status --json"))
            assert False, output

        machine.succeed(run_as("alice", "flake-updater show"))
        time.sleep(5)
        machine.screenshot("gtk-ready")

        machine.execute(
            run_as(
                "alice",
                "gsettings set org.gnome.desktop.interface color-scheme prefer-dark",
            )
        )
        time.sleep(2)
        machine.screenshot("gtk-ready-dark")

        machine.succeed(run_as("alice", "flake-updater invoke install"))
        try:
            machine.wait_until_succeeds(
                run_as("alice", "flake-updater status --json")
                + ' | grep -q ".phase.:.done."',
                timeout=120,
            )
        except Exception:
            _, output = machine.execute(run_as("alice", "flake-updater status --json"))
            assert False, output
        machine.screenshot("gtk-done")

        machine.send_key("ctrl-h")
        time.sleep(2)
        machine.screenshot("gtk-history")
  ''
  + lib.optionalString (desktop == "cosmic") ''
    with subtest("a polkit agent is registered"):
        machine.wait_until_succeeds("pgrep -f cosmic-osd")

    with subtest("enable and checkout are a complete setup"):
        try:
            machine.wait_until_succeeds(
                run_as("alice", "flake-updater status --json")
                + ' | grep -Eq ".phase.:.(idle|available|blocked)."',
                timeout=60,
            )
        except Exception:
            _, output = machine.execute(run_as("alice", "flake-updater status --json"))
            assert False, output
        _, notify_log = machine.execute("cat /tmp/notify.log 2>&1")
        assert "Set up system updates" not in notify_log, notify_log

    with subtest("local changes: test then switch"):
        machine.succeed(
            run_as(
                "alice",
                "sed -i 's/fake-toplevel/local-toplevel/' /home/alice/dotfiles/flake.nix",
            )
        )
        machine.succeed(run_as("alice", "flake-updater test"))
        try:
            machine.wait_until_succeeds(
                run_as("alice", "flake-updater status --json") + ' | grep -q "Test passed"',
                timeout=120,
            )
        except Exception:
            _, output = machine.execute(run_as("alice", "flake-updater status --json"))
            assert False, output
        _, profile = machine.execute("readlink -f /nix/var/nix/profiles/system")
        assert "local-toplevel" not in profile, profile

        machine.succeed(run_as("alice", "flake-updater switch"))
        try:
            machine.wait_until_succeeds(
                run_as("alice", "flake-updater status --json") + ' | grep -q "Changes installed"',
                timeout=120,
            )
        except Exception:
            _, output = machine.execute(run_as("alice", "flake-updater status --json"))
            assert False, output
        _, profile = machine.execute("readlink -f /nix/var/nix/profiles/system")
        assert "local-toplevel" in profile, profile
  ''
  + lib.optionalString (desktop == "hyprland") ''
    import time
    import json
    import tempfile
    from pathlib import Path

    # The compositor may not have created its instance directory and IPC
    # socket yet this early, before the window subtest's own waits.
    machine.wait_until_succeeds(
        "test -n \"$(ls -A /run/user/1000/hypr 2>/dev/null)\"", timeout=60
    )
    sig = machine.succeed("ls /run/user/1000/hypr").strip().splitlines()[0]

    def hyprctl(cmd):
        return run_as("alice", f"HYPRLAND_INSTANCE_SIGNATURE={sig} hyprctl {cmd}")

    def panel_windows():
        clients = json.loads(machine.succeed(hyprctl("-j clients")))
        return [client for client in clients if client["title"] == "Flake Updater"]

    def panel_status():
        return json.loads(machine.succeed(run_as("alice", "flake-updater status --json")))

    def wait_for_panel(count):
        for _ in range(30):
            if len(panel_windows()) == count:
                # Let the opening animation and the size settle.
                time.sleep(2)
                return
            time.sleep(1)
        _, panel_log = machine.execute(
            run_as("alice", "journalctl --user -u flake-updater-panel.service --no-pager -n 100 2>&1")
        )
        assert False, f"{panel_windows()}\n{panel_status()}\n{panel_log}"

    def stable_window():
        # Hyprland can still be re-centering the window while its bar
        # loads; wait for two consecutive reads to agree.
        previous = None
        for _ in range(30):
            window = panel_windows()[0]
            current = (window["at"], window["size"])
            if current == previous:
                return window
            previous = current
            time.sleep(1)
        assert False, f"window position did not settle: {window}"

    # The socket directory can exist slightly before hyprctl can actually
    # connect to it and report a monitor.
    machine.wait_until_succeeds(hyprctl("-j monitors") + ' | grep -q "id.:"', timeout=60)
    monitor = json.loads(machine.succeed(hyprctl("-j monitors")))[0]

    def pointer(events):
        assert machine.qmp_client is not None
        machine.qmp_client.send("input-send-event", {"events": events})
        time.sleep(0.3)

    def move(x, y):
        pointer(
            [
                {"type": "abs", "data": {"axis": axis, "value": int(value * 32767 / size)}}
                for axis, value, size in (
                    ("x", x, monitor["width"]),
                    ("y", y, monitor["height"]),
                )
            ]
        )

    def button(down):
        pointer([{"type": "btn", "data": {"button": "left", "down": down}}])

    def click_history_point():
        # Re-read the position: a page switch can change the window's
        # height, and Hyprland re-centers it.
        window = panel_windows()[0]
        x, y = window["at"]
        w, _ = window["size"]
        move(x + w - 72, y + 32)
        button(True)
        button(False)

    def screen_pixel(x, y):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "screen.ppm"
            machine.send_monitor_command(f"screendump {path}")
            magic, size, depth, data = path.read_bytes().split(b"\n", 3)
        assert (magic, depth) == (b"P6", b"255"), (magic, size, depth)
        offset = 3 * (y * int(size.split()[0]) + x)
        return data[offset : offset + 3].hex()

    with subtest("the panel unit starts while the popup is held, without UWSM"):
        machine.wait_until_succeeds(
            run_as("alice", "systemctl --user is-active flake-updater-panel.service")
        )

    with subtest("the panel is shown before setup is answered"):
        machine.succeed(run_as("alice", "flake-updater show"))
        wait_for_panel(1)
        machine.screenshot("panel-setup")

        # The sole "Use this folder" button is disabled until a folder is
        # entered; hover it to see its reason on a second line.
        window = stable_window()
        x, y = window["at"]
        w, h = window["size"]
        color = screen_pixel(x + 10, y + h // 2)
        assert color == "123456", color

        move(x + w / 2, y + h - 86)
        time.sleep(1.5)
        machine.screenshot("panel-tooltip-disabled")

        machine.succeed(run_as("alice", "flake-updater invoke hide"))
        wait_for_panel(0)

    with subtest("the setup is answered"):
        machine.succeed(
            run_as(
                "alice",
                'flake-updater setup --configuration testhost -- /home/alice/dotfiles',
            )
        )
        machine.wait_until_succeeds(
            run_as("alice", "flake-updater status --json")
            + ' | grep -Eq ".phase.:.(idle|available|blocked)."'
        )

    with subtest("the installed launcher entry runs `flake-updater show`"):
        desktop_entry = machine.succeed(
            "cat /run/current-system/sw/share/applications/io.github.gako358.FlakeUpdater.desktop"
        )
        assert "Exec=flake-updater show" in desktop_entry, desktop_entry

    with subtest("the panel is a centered, movable window with a working close button"):
        # Wait for a real button before showing the panel: a burst of
        # daemon signals around setup can otherwise drop the one that
        # would tell an already-open panel its view just grew.
        try:
            machine.wait_until_succeeds(
                run_as("alice", "flake-updater status --json") + ' | grep -q ".action.:"',
                timeout=90,
            )
        except Exception:
            _, output = machine.execute(run_as("alice", "flake-updater status --json"))
            assert False, output

        machine.succeed(run_as("alice", "flake-updater show"))
        wait_for_panel(1)
        machine.screenshot("panel-idle")

        # `reserved` is all zeros until Hyprland actually draws its bar;
        # wait for two consecutive reads to agree instead of trusting the
        # first one taken right after startup.
        previous_reserved = None
        for _ in range(30):
            monitor = json.loads(machine.succeed(hyprctl("-j monitors")))[0]
            if monitor["reserved"] == previous_reserved:
                break
            previous_reserved = monitor["reserved"]
            time.sleep(1)
        else:
            assert False, f"monitor layout did not settle: {monitor}"

        window = panel_windows()[0]
        x, y = window["at"]
        w, h = window["size"]
        assert window["floating"], window
        # Hyprland centers within the area its bars leave free.
        left, top, right, bottom = monitor["reserved"]
        assert abs((x + w / 2) - (left + monitor["width"] - right) / 2) <= 2, (window, monitor)
        assert abs((y + h / 2) - (top + monitor["height"] - bottom) / 2) <= 2, (window, monitor)

        before_tooltip = stable_window()
        tx, ty = before_tooltip["at"]
        move(tx + w - 72, ty + 32)
        time.sleep(1.5)
        machine.screenshot("panel-tooltip")
        after_tooltip = panel_windows()[0]
        assert (
            after_tooltip["at"] == before_tooltip["at"]
            and after_tooltip["size"] == before_tooltip["size"]
        ), (before_tooltip, after_tooltip)

        # Inside the window but on no button, so the window keeps
        # keyboard focus for the following Tab.
        move(x + 60, y + 30)
        machine.send_key("tab")
        time.sleep(1.5)
        machine.screenshot("panel-tooltip-focus")

        _, panel_log = machine.execute(
            run_as("alice", "journalctl --user -u flake-updater-panel.service --no-pager -n 200 2>&1")
        )
        assert "Tooltip.qml" not in panel_log, panel_log

        move(x + 60, y + 30)
        button(True)
        for step in range(1, 11):
            move(x + 60 + 10 * step, y + 30 + 10 * step)
        button(False)
        time.sleep(1)
        moved = panel_windows()[0]["at"]
        assert moved[0] > x + 50 and moved[1] > y + 50, (window, moved)

        move(moved[0] + w - 32, moved[1] + 32)
        button(True)
        button(False)
        wait_for_panel(0)
        assert panel_status()["popup"] == "none", panel_status()

    with subtest("closing the window through Hyprland hides the popup"):
        machine.succeed(run_as("alice", "flake-updater show"))
        wait_for_panel(1)
        # Bound to closing the active window in Hyprland's default config.
        machine.send_key("meta_l-c")
        wait_for_panel(0)
        assert panel_status()["popup"] == "none", panel_status()

    with subtest("a new commit is pushed to the mirror, and the update is found"):
        pushed_commit = machine.succeed(
            run_as(
                "alice",
                "cd /tmp && rm -rf push && git clone -q /var/lib/flake-updater-fixture/mirror.git push "
                "&& git -C push config user.email t@t.example "
                "&& git -C push config user.name t "
                # Byte-identical flake.nix: only the commit hash changes.
                "&& echo change > push/CHANGE_MARKER "
                "&& git -C push add CHANGE_MARKER "
                "&& git -C push commit -qam change "
                "&& git -C push push -q origin HEAD:main "
                "&& git -C push rev-parse HEAD",
            )
        ).strip()
        machine.succeed(run_as("alice", "flake-updater check"))
        # The fixture is never identified, so relation stays
        # unknown_revision/idle forever; Update is still valid once a
        # target exists. remote_revision already holds the fixture's own
        # initial commit before this push, so the exact pushed hash is
        # checked instead of only "not null".
        try:
            machine.wait_until_succeeds(
                run_as("alice", "flake-updater status --json")
                + f' | grep -q "remote_revision.:.{pushed_commit}."'
                + " && "
                + run_as("alice", "flake-updater status --json")
                + ' | grep -q "checking.:false"',
                timeout=60,
            )
        except Exception:
            _, output = machine.execute(run_as("alice", "flake-updater status --json"))
            assert False, output

    with subtest("the update asks for the password and gets NoAgent"):
        profile_before = machine.succeed("readlink -f /nix/var/nix/profiles/system").strip()
        machine.succeed(run_as("alice", "flake-updater invoke update"))
        try:
            machine.wait_until_succeeds(
                run_as("alice", "flake-updater status --json")
                + ' | grep -q ".phase.:.ready."',
                timeout=90,
            )
        except Exception:
            _, output = machine.execute(run_as("alice", "flake-updater status --json"))
            assert False, output
        profile_after = machine.succeed("readlink -f /nix/var/nix/profiles/system").strip()
        assert profile_after == profile_before, profile_after

        machine.succeed(run_as("alice", "flake-updater show"))
        wait_for_panel(1)
        machine.screenshot("panel-ready")

        wait_for_panel(1)
        click_history_point()
        time.sleep(2)
        machine.screenshot("panel-history-empty")

        wait_for_panel(1)
        click_history_point()

        machine.succeed(run_as("alice", "flake-updater invoke install"))
        try:
            machine.wait_until_succeeds(
                run_as("alice", "flake-updater status --json")
                + ' | grep -q "password_agent.:true"',
                timeout=60,
            )
        except Exception:
            _, output = machine.execute(run_as("alice", "flake-updater status --json"))
            _, sysjournal = machine.execute(
                "journalctl --no-pager -g 'oom|[Kk]ill|flake-updater' 2>&1 | tail -n 40"
            )
            assert False, output + "\n---\n" + sysjournal

    with subtest("Continue: the panel's own password prompt accepts alice's password"):
        # A real interactive authentication: the polkit rule does not
        # answer for alice on Hyprland.
        machine.succeed(run_as("alice", "flake-updater invoke retry"))

        # No external signal for "the prompt now has keyboard focus";
        # wait for awaiting_password, then settle briefly.
        machine.wait_until_succeeds(
            run_as("alice", "flake-updater status --json")
            + ' | grep -q "awaiting_password.:true"',
            timeout=30,
        )
        time.sleep(5)
        machine.screenshot("panel-password")
        machine.send_chars("alice\n")
        try:
            machine.wait_until_succeeds(
                run_as("alice", "flake-updater status --json") + ' | grep -q ".phase.:.done."',
                timeout=60,
            )
        except Exception:
            status = machine.execute(run_as("alice", "flake-updater status --json"))
            layers = machine.execute(hyprctl("layers") + " 2>&1")
            panel_log = machine.execute(
                run_as("alice", "journalctl --user -u flake-updater-panel.service --no-pager -n 100 2>&1")
            )
            assert False, f"status={status!r}\nlayers={layers!r}\npanel_log={panel_log!r}"

        # The window is hidden while awaiting_password is true, and done
        # can be reported before it is mapped again; show it and wait for
        # it before trusting panel_windows() again.
        machine.succeed(run_as("alice", "flake-updater show"))
        wait_for_panel(1)
        machine.screenshot("panel-done")
        wait_for_panel(1)
        click_history_point()
        time.sleep(2)
        machine.screenshot("panel-history")

        # Close (Done -> Idle), so the next subtest's Check is valid.
        machine.succeed(run_as("alice", "flake-updater invoke close"))

    with subtest("a second update, with polkit-gnome started first, never asks the panel"):
        # password_agent only ever latches true; restart the daemon for a
        # clean false before checking a second, already-agented attempt.
        pushed_commit2 = machine.succeed(
            run_as(
                "alice",
                "cd /tmp && rm -rf push2 && git clone -q /var/lib/flake-updater-fixture/mirror.git push2 "
                "&& git -C push2 config user.email t@t.example "
                "&& git -C push2 config user.name t "
                "&& echo change2 > push2/CHANGE_MARKER "
                "&& git -C push2 add CHANGE_MARKER "
                "&& git -C push2 commit -qam change2 "
                "&& git -C push2 push -q origin HEAD:main "
                "&& git -C push2 rev-parse HEAD",
            )
        ).strip()
        machine.succeed(
            run_as("alice", "systemctl --user restart flake-updater.service")
        )
        machine.wait_until_succeeds(
            run_as("alice", "systemctl --user is-active flake-updater.service"), timeout=60
        )
        machine.succeed(
            run_as("alice", "systemctl --user start polkit-gnome-authentication-agent-1.service")
        )
        machine.wait_until_succeeds("pgrep -f polkit-gnome-authentication-agent-1")
        machine.succeed(run_as("alice", "flake-updater check"))
        try:
            machine.wait_until_succeeds(
                run_as("alice", "flake-updater status --json")
                + f' | grep -q "remote_revision.:.{pushed_commit2}."'
                + " && "
                + run_as("alice", "flake-updater status --json")
                + ' | grep -q "checking.:false"',
                timeout=60,
            )
        except Exception:
            _, output = machine.execute(run_as("alice", "flake-updater status --json"))
            assert False, output

        profile_before = machine.succeed("readlink -f /nix/var/nix/profiles/system").strip()
        machine.succeed(run_as("alice", "flake-updater invoke update"))
        try:
            machine.wait_until_succeeds(
                run_as("alice", "flake-updater status --json")
                + ' | grep -q ".phase.:.ready."',
                timeout=90,
            )
        except Exception:
            _, output = machine.execute(run_as("alice", "flake-updater status --json"))
            assert False, output
        profile_after = machine.succeed("readlink -f /nix/var/nix/profiles/system").strip()
        assert profile_after == profile_before, profile_after

        machine.succeed(run_as("alice", "flake-updater invoke install"))
        # Wait for the real CheckAuthorization to actually be in flight
        # (awaiting_password), then give polkit-gnome time to receive and
        # sit on the request, before checking it never set password_agent.
        machine.wait_until_succeeds(
            run_as("alice", "flake-updater status --json")
            + ' | grep -q "awaiting_password.:true"',
            timeout=60,
        )
        time.sleep(5)
        _, output = machine.execute(run_as("alice", "flake-updater status --json"))
        assert '"password_agent":false' in output, output
        assert '"phase":"activating"' in output, output
        machine.succeed(run_as("alice", "flake-updater invoke hide"))
  '';
}
