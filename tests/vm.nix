{
  pkgs,
  self,
  nixosTest,
  ...
}:
let
  # A self-contained fixture flake (no inputs) whose only job is to be
  # discoverable and, once the daemon cannot prove the running revision,
  # buildable: `nixosConfigurations.testhost.config.system.build.toplevel`
  # is a tiny raw derivation (name/system/builder = "/bin/sh"/args, per the
  # plan's "tiny raw derivations" note), not a real `lib.nixosSystem`. It
  # satisfies the helper's path checks (owned by root here, thanks to
  # `virtualisation.useNixStoreImage`) but its `switch-to-configuration`
  # always exits 0 without doing anything, so it is safe to actually
  # "switch" to from the daemon's own update pipeline.
  fixtureMirror =
    pkgs.runCommand "flake-updater-vm-fixture-mirror" { nativeBuildInputs = [ pkgs.git ]; }
      ''
        set -e
        export HOME=$TMPDIR
        mkdir -p $out
        git init -q --bare "$out/mirror.git"
        git clone -q "$out/mirror.git" repo
        cd repo
        git config user.email test@example.com
        git config user.name test
        cat > flake.nix <<'EOF'
        {
          outputs = _: {
            nixosConfigurations.testhost.config.system.build.toplevel = derivation {
              name = "fake-toplevel";
              system = "x86_64-linux";
              builder = "/bin/sh";
              PATH = "${pkgs.coreutils}/bin";
              args = [
                "-c"
                "mkdir -p $out/bin && : > $out/activate && : > $out/init-interface-version && : > $out/nixos-version && printf x86_64-linux > $out/system && { printf '#!/bin/sh\\n'; printf 'exit 0\\n'; } > $out/bin/switch-to-configuration && chmod +x $out/bin/switch-to-configuration"
              ];
            };
          };
        }
        EOF
        git add flake.nix
        git commit -q -m initial
        git push -q origin HEAD:main
        git -C "$out/mirror.git" symbolic-ref HEAD refs/heads/main
      '';
in
nixosTest {
  name = "flake-updater";

  nodes.machine =
    { ... }:
    {
      imports = [ self.nixosModules.default ];

      # grub.enable defaults to true (!boot.isContainer) and `switch`
      # actually runs grub-install against the (unbootable, virtio) test
      # disk, which fails. nixos/tests/switch-test.nix disables it for the
      # same reason: `switch-to-configuration boot` only *warns* that it
      # does not know how to make the configuration bootable, it does not
      # fail, so no boot loader is needed to exercise switch/boot here.
      boot.loader.grub.enable = false;

      # The host store shared over 9p is not root-owned, which fails the
      # helper's "owned by root" path check and (for the same reason) the
      # clean-up's own re-validation of the profile before it runs
      # `switch-to-configuration boot`. A just-in-time, writable store
      # image is root-owned. No real boot loader is configured (as
      # nixos/tests/switch-test.nix does): `switch-to-configuration boot`
      # only warns about that, it does not fail.
      virtualisation = {
        useNixStoreImage = true;
        writableStore = true;
        additionalPaths = [ fixtureMirror ];
      };

      # Three extra real, distinct, root-owned systems to switch between
      # and to use as clean-up generations, next to the node's own toplevel.
      specialisation = {
        other1.configuration.environment.etc."flake-updater-marker".text = "other1";
        other2.configuration.environment.etc."flake-updater-marker".text = "other2";
        other3.configuration.environment.etc."flake-updater-marker".text = "other3";
      };

      users.users.alice = {
        isNormalUser = true;
        extraGroups = [ "wheel" ];
      };
      users.users.bob.isNormalUser = true;

      # A real, root-owned /etc/nixos with its own .git/config and a
      # remote, cloned from the bare mirror, not a symlink into the store.
      systemd.services.flake-updater-vm-fixture = {
        wantedBy = [ "multi-user.target" ];
        before = [ "multi-user.target" ];
        path = [ pkgs.git ];
        serviceConfig = {
          Type = "oneshot";
          RemainAfterExit = true;
        };
        # Runs again on every boot; after a reboot that follows an
        # at-boot install /etc/nixos is already a clone from an earlier
        # start, and a second `git clone` into it would fail.
        script = ''
          if [ ! -e /etc/nixos/.git ]; then
            git clone -q ${fixtureMirror}/mirror.git /etc/nixos
          fi
        '';
      };

      services.flake-updater = {
        enable = true;
        users = [ "alice" ];
      };

      # Simulates an already-authenticated admin session for the two test
      # subjects, in place of an interactive polkit agent (there is none in
      # this headless VM). It only grants the three flake-updater actions
      # for these two specific test users, and never changes the shipped
      # `auth_admin` defaults in data/io.github.gako358.FlakeUpdater.policy.
      security.polkit.extraConfig = ''
        polkit.addRule(function(action, subject) {
          var actions = [
            "io.github.gako358.FlakeUpdater.activate",
            "io.github.gako358.FlakeUpdater.roll-back",
            "io.github.gako358.FlakeUpdater.clean"
          ];
          if (actions.indexOf(action.id) == -1) {
            return null;
          }
          if (subject.user == "alice") {
            return polkit.Result.YES;
          }
          if (subject.user == "bob") {
            return polkit.Result.NO;
          }
          return null;
        });
      '';
    };

  testScript =
    { nodes, ... }:
    let
      original = nodes.machine.system.build.toplevel;
      other1 = nodes.machine.specialisation.other1.configuration.system.build.toplevel;
      other2 = nodes.machine.specialisation.other2.configuration.system.build.toplevel;
      other3 = nodes.machine.specialisation.other3.configuration.system.build.toplevel;
    in
    ''
      import uuid

      def run_as(user, cmd):
          return f"su - {user} -c 'XDG_RUNTIME_DIR=/run/user/$(id -u) {cmd}'"

      def busctl_helper(command, *args):
          quoted = " ".join(str(arg) for arg in args)
          return (
              "busctl call io.github.gako358.FlakeUpdaterHelper1 "
              "/io/github/gako358/FlakeUpdaterHelper1 "
              f"io.github.gako358.FlakeUpdaterHelper1 {command} {quoted} 2>&1"
          )

      def generation_count():
          return int(
              machine.succeed(
                  "ls /nix/var/nix/profiles/ 2>/dev/null | grep -c 'system-[0-9]*-link' || true"
              ).strip()
          )

      def running_marker():
          status, output = machine.execute("cat /etc/flake-updater-marker 2>/dev/null")
          return output.strip() if status == 0 else ""

      def profile_toplevel():
          return machine.succeed("readlink -f /nix/var/nix/profiles/system").strip()

      machine.wait_for_unit("multi-user.target")
      machine.wait_for_unit("flake-updater-vm-fixture.service")
      machine.succeed("loginctl enable-linger alice bob")

      with subtest("the helper is D-Bus activated on demand"):
          status, output = machine.execute(
              "busctl call io.github.gako358.FlakeUpdaterHelper1 "
              "/io/github/gako358/FlakeUpdaterHelper1 io.github.gako358.FlakeUpdaterHelper1 "
              "GetOperation s deadbeefdeadbeefdeadbeefdeadbeef 2>&1"
          )
          assert status != 0, output
          assert "no such operation" in output, output
          machine.wait_for_unit("flake-updater-helper.service")

      with subtest("the daemon runs for alice (ConditionUser), not for bob"):
          machine.wait_until_succeeds(
              run_as("alice", "systemctl --user is-active flake-updater.service"), timeout=30
          )
          machine.fail(run_as("bob", "systemctl --user is-active flake-updater.service"))
          status, _ = machine.execute(run_as("bob", "flake-updater status --json"), timeout=15)
          assert status == 3, f"expected exit 3 (daemon unreachable) for bob, got {status}"

      with subtest("a root-owned /etc/nixos is read without a git ownership error"):
          machine.succeed("test -d /etc/nixos/.git")
          # The daemon scans for a folder on its own right after it starts
          # (phase "setup", setup.busy true); Choose is refused while that
          # runs, so wait for setup's own busy field before calling it.
          machine.wait_until_succeeds(
              # "." stands for the quote between the key and the colon, so
              # no shell-quoting of literal `"` through `su -c '...'` is
              # needed.
              run_as("alice", "flake-updater status --json | grep -q busy.:false"),
              timeout=180,
          )
          status, output = machine.execute(
              run_as(
                  "alice",
                  "busctl --user call io.github.gako358.FlakeUpdater1 "
                  "/io/github/gako358/FlakeUpdater1 io.github.gako358.FlakeUpdater1 "
                  "Choose ss /etc/nixos testhost",
              )
          )
          assert status == 0, output
          # Choose only starts the read; "setup" stays set (not null) while
          # it runs and until it is picked again. A single JSON line can
          # never contain "belongs to another user" before the read even
          # starts, so that check alone would pass instantly and prove
          # nothing: wait for the read to actually finish first.
          machine.wait_until_succeeds(
              run_as("alice", "flake-updater status --json | grep -q setup.:null"),
              timeout=180,
          )
          status_json = machine.succeed(run_as("alice", "flake-updater status --json"))
          assert "belongs to another user" not in status_json, status_json

      with subtest("the helper rejects an unauthorized caller"):
          op = uuid.uuid4().hex
          status, output = machine.execute(
              run_as("bob", busctl_helper("Activate", "ss", op, "${original}"))
          )
          assert status != 0, output
          assert "not allowed to install" in output, output

      with subtest("an invalid path is rejected"):
          op = uuid.uuid4().hex
          bogus = "/nix/store/0000000000000000000000000000000-bogus"
          status, output = machine.execute(
              run_as("alice", busctl_helper("Activate", "ss", op, bogus))
          )
          assert status != 0, output
          assert "not a valid system toplevel" in output, output

      with subtest("clean-up keeps 2 over four generations, then has nothing left to do"):
          before = generation_count()
          for path in ["${other2}", "${other3}", "${original}", "${other1}"]:
              machine.succeed(f"nix-env -p /nix/var/nix/profiles/system --set {path}")
          assert generation_count() == before + 4

          op_clean = uuid.uuid4().hex
          machine.succeed(run_as("alice", busctl_helper("Clean", "su", op_clean, 2)))
          machine.wait_until_succeeds(
              run_as("alice", busctl_helper("GetOperation", "s", op_clean) + " | grep -q cleaned"),
              timeout=120,
          )
          # other2 and other3 are neither the booted, the running nor the
          # profile's own (newest two, kept regardless) generation, so they
          # are exactly the two that must be gone; original (booted) and
          # other1 (current) must both survive.
          assert generation_count() == before + 2

          op_clean_again = uuid.uuid4().hex
          status, output = machine.execute(
              run_as("alice", busctl_helper("Clean", "su", op_clean_again, 2))
          )
          assert status != 0, output
          assert generation_count() == before + 2

      with subtest("a switch, with a second concurrent call for the same user"):
          was_active = machine.succeed(
              run_as("alice", "systemctl --user is-active flake-updater.service")
          ).strip()
          assert was_active == "active"

          op_a = uuid.uuid4().hex
          op_b = uuid.uuid4().hex
          cmd_a = run_as("alice", busctl_helper("Activate", "ss", op_a, "${original}"))
          cmd_b = run_as("alice", busctl_helper("Activate", "ss", op_b, "${original}"))
          combined = machine.succeed(
              f"( {cmd_a} ; echo A=$? ) & ( {cmd_b} ; echo B=$? ) & wait"
          )
          assert "A=0" in combined or "B=0" in combined, combined

          switch_op = None
          diagnostics = []
          for op in (op_a, op_b):
              try:
                  machine.wait_until_succeeds(
                      run_as("alice", busctl_helper("GetOperation", "s", op) + " | grep -q switched"),
                      timeout=180,
                  )
                  switch_op = op
              except Exception:
                  _, raw = machine.execute(run_as("alice", busctl_helper("GetOperation", "s", op)))
                  diagnostics.append(f"{op}: {raw}")

          if switch_op is None:
              _, journal = machine.execute(
                  "journalctl -u 'flake-updater-activation*' --no-pager -n 300 2>&1"
              )
              assert False, combined + "\n---\n" + "\n".join(diagnostics) + "\n---\n" + journal
          machine.wait_until_succeeds(
              run_as("alice", "systemctl --user is-active flake-updater.service"), timeout=60
          )

      with subtest("roll back to the old system, after a bad retry"):
          op_bad = uuid.uuid4().hex
          status, output = machine.execute(
              run_as(
                  "alice",
                  busctl_helper("RollBack", "ss", op_bad, "deadbeefdeadbeefdeadbeefdeadbeef"),
              )
          )
          assert status != 0, output

          op_rb = uuid.uuid4().hex
          machine.succeed(run_as("alice", busctl_helper("RollBack", "ss", op_rb, switch_op)))
          machine.wait_until_succeeds(
              run_as("alice", busctl_helper("GetOperation", "s", op_rb) + " | grep -q switched"),
              timeout=180,
          )

      with subtest("an at-boot install survives a reboot, then a direct profile change refuses roll back"):
          op_boot_setup = uuid.uuid4().hex
          machine.succeed(run_as("alice", busctl_helper("Activate", "ss", op_boot_setup, "${other1}")))
          machine.wait_until_succeeds(
              run_as("alice", busctl_helper("GetOperation", "s", op_boot_setup) + " | grep -q switched"),
              timeout=180,
          )
          assert running_marker() == "other1"

          op_boot = uuid.uuid4().hex
          machine.succeed(run_as("alice", busctl_helper("ActivateAtBoot", "ss", op_boot, "${original}")))
          machine.wait_until_succeeds(
              run_as("alice", busctl_helper("GetOperation", "s", op_boot) + " | grep -q next_boot"),
              timeout=180,
          )
          assert running_marker() == "other1"
          assert profile_toplevel() == "${original}"

          machine.shutdown()
          machine.start()
          machine.wait_for_unit("multi-user.target")
          machine.wait_for_unit("flake-updater-vm-fixture.service")
          # alice's user session (and its runtime directory, needed by
          # `su - alice` below) comes up through linger, not a login, and
          # is not guaranteed to be ready the moment multi-user.target is,
          # same as right after the first boot above.
          machine.wait_until_succeeds(
              run_as("alice", "systemctl --user is-active flake-updater.service"), timeout=30
          )

          machine.succeed("test -f /var/lib/flake-updater/rollback.json")

          op_rb_boot = uuid.uuid4().hex
          machine.succeed(run_as("alice", busctl_helper("RollBack", "ss", op_rb_boot, op_boot)))
          machine.wait_until_succeeds(
              run_as("alice", busctl_helper("GetOperation", "s", op_rb_boot) + " | grep -q switched"),
              timeout=180,
          )
          assert running_marker() == "other1"
          assert profile_toplevel() == "${other1}"

          machine.succeed("nix-env -p /nix/var/nix/profiles/system --set ${other2}")

          op_rb_refused = uuid.uuid4().hex
          status, output = machine.execute(
              run_as("alice", busctl_helper("RollBack", "ss", op_rb_refused, op_boot))
          )
          assert status != 0, output
          assert "the system was changed in another way" in output, output
          assert profile_toplevel() == "${other2}"
    '';
}
