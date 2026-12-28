# flake-updater

A NixOS and Home Manager module that checks when your flake repository is ahead of the running system and offers to update now or later.

<table>
  <tr>
    <td width="50%" valign="top"><img src="docs/images/update.png" alt="Hyprland panel showing that the system is up to date, with Check now and Roll back buttons"></td>
    <td width="50%" valign="top"><img src="docs/images/check.png" alt="Hyprland panel showing an untested local change, with Test changes and Switch to changes buttons"></td>
  </tr>
  <tr>
    <td align="center">System up to date</td>
    <td align="center">Local changes to test or switch to</td>
  </tr>
</table>

## What it does

The daemon runs shortly after login and then every 4 hours (configurable). When the remote branch has commits your system lacks, a popup appears asking whether to update now, in 1 hour, in 4 hours, or tomorrow at 09:00. If you choose to update, the flake is fast-forwarded (if you have a local checkout), built, and switched to. During building, progress is shown live. When done, a summary displays the packages changed, size change, commits included, and any services that failed. If the kernel changed, you can restart now or later.

If your checkout has uncommitted changes or is on a different branch, the update is blocked with an explanation. You can fix the checkout and try again.

Cleanup removes old system generations before an update starts. You choose how many to keep (default 3). Home Manager can also clean up. Both features show a password dialog when needed. Rollback restores the previous system if something went wrong.

## Requirements

Linux with NixOS or standalone Home Manager, Nix with flakes enabled. Nothing else is required.

## Use only one automatic updater

Do not run flake-updater together with anything else that updates the same system on its own, such as `system.autoUpgrade`, a timer, or a script that runs `nh` or `nixos-rebuild`. Two updaters could switch the system behind each other's back, and if both switch at the same time one of them fails with "Another update is already running."

Running `nh os switch` or `nixos-rebuild` yourself is fine, as long as no flake-updater update is running. The next check detects the new system.

Other tools that remove generations follow their own rules. If you use `nh clean`, `nix-env`, or `nix.gc` with `--delete-older-than`, the number of generations shown in the popup can change.

## Desktops

On Hyprland, you get a bundled panel with a minimal theme. The panel's colours can be changed with `settings.theme` (see [Panel theme](#panel-theme)). On GNOME, COSMIC and other desktops, you get a GTK app. The app shows the same popups, buttons and progress. The choice is automatic based on the running desktop, or set with the `settings.ui` option (see below).

The panel is a separate process and does not interfere with your own Quickshell shell, if you run one. Setting `ui = "gtk"` leaves out the Quickshell dependency.

## Install

Add flake-updater as an input, import the module, set `enable = true;` and point `settings.checkout` at your flake's checkout. That is the whole setup: no question is asked, and the app is ready as soon as it starts. Without `checkout` or `remote`, the daemon instead runs the interactive setup described in [First start](#first-start).

### With flake-parts (like the author's dotfiles)

```nix
# flake.nix
inputs.flake-updater = {
  url = "github:Gako358/flake-updater";
  inputs.nixpkgs.follows = "nixpkgs";
  inputs.flake-parts.follows = "flake-parts"; # only if you use flake-parts
};

# modules/programs/flake-updater.nix
{ inputs, ... }:
{
  flake.nixosModules.programs-flake-updater = {
    imports = [ inputs.flake-updater.nixosModules.default ];
    services.flake-updater.enable = true;
    services.flake-updater.settings.checkout = "/home/alice/dotfiles";
  };
}
```

### Plain NixOS

```nix
outputs = { self, nixpkgs, flake-updater, ... }: {
  nixosConfigurations.laptop = nixpkgs.lib.nixosSystem {
    system = "x86_64-linux";
    modules = [
      ./configuration.nix
      flake-updater.nixosModules.default
      {
        services.flake-updater.enable = true;
        services.flake-updater.settings.checkout = "/home/alice/dotfiles";
      }
    ];
  };
};
```

### Standalone Home Manager

```nix
homeConfigurations."alice@laptop" = home-manager.lib.homeManagerConfiguration {
  pkgs = nixpkgs.legacyPackages.x86_64-linux;
  modules = [
    ./home.nix
    flake-updater.homeModules.default
    {
      services.flake-updater.enable = true;
      services.flake-updater.settings.checkout = "/home/alice/dotfiles";
    }
  ];
};
```

For faster detection without an automatic search, pass the flake to your modules:

```nix
# nixosSystem
specialArgs = { inherit inputs; };

# homeManagerConfiguration
extraSpecialArgs = { inherit inputs; };
```

```nix
services.flake-updater.settings = {
  checkout = "/home/alice/dotfiles";  # or remote only, to build without a local folder
  branch = "main";  # only needed when you do not follow the remote's default branch
  configuration = "laptop";  # only needed when it differs from the expected name
  keepGenerations = 5;  # default 3
};
```

To set the panel colours, see [Panel theme](#panel-theme).

`branch` and `configuration` are both optional even with `checkout` or `remote` set: the remote's default branch is used otherwise, and `configuration` defaults to the host name on NixOS, or to `user@host` falling back to `user` on Home Manager. For Home Manager, setting `configuration` also lets the daemon start without fetching or evaluating the flake.

If you are upgrading from an older version and had saved a folder whose configuration name differs from your host name, set `settings.configuration` to that name: the saved choice itself is dropped by the upgrade.

## First start

When the daemon starts for the first time, it looks for your NixOS or Home Manager configuration in common places: `/etc/nixos`, `~/.config/nixos`, `~/.config/home-manager`, `~/.config/nixpkgs`, `~/nixos`, `~/.nixos`, `~/nixos-config`, `~/nix-config`, `~/nix`, `~/dotfiles`, `~/.dotfiles`, `~/.config/dotfiles`, and `~/flake`. It also searches subdirectories up to depth 3 (skipping hidden folders, `node_modules` and `target`). A folder counts when it has both `flake.nix` and `.git`, and when `git grep -q -F nixosConfigurations HEAD -- '*.nix'` succeeds for NixOS, or `homeConfigurations` for Home Manager.

A popup shows the folders found. Choose one or type a path to use another. The setup checks that the path exists, is a git repository, has a committed `flake.nix`, and finds matching NixOS or Home Manager configurations. If no configuration has the expected name (your host name or `username@host`), it asks you to pick one. The choice is saved and not asked again.

If you later want to change the folder, use `flake-updater setup` or the "Change folder" button in the popup.

**Systems that wipe the root at boot:** The state directory is `${XDG_STATE_HOME:-~/.local/state}/flake-updater`. With `checkout` or `remote` configured, everything works with an empty state directory: nothing is asked again, and updates, Test and Switch keep working. Without either, the folder choice itself is lost and asked for again. With impermanence or other tools that erase the root partition at reboot, losing the state directory loses:
- "Later" and not offering a rolled back update again, both forgotten.
- That your changes passed the test, so the warning in the popup returns.
- The exact content of a local switch: after a reboot the system can be called up to date despite uncommitted changes, or the pushed commit can be offered once more.
- A full fetch of the repository, repeated after every boot.
- The commit a system without a clean revision was built from, searched for again after every boot.
- The roll back record, kept separately in `/var/lib/flake-updater`. Without it, "Roll back" either disappears or, if pressed, says the roll back is no longer available without changing anything.
- The update history. "History" then starts empty again.

**Unknown running commit:** When the daemon starts, it identifies which commit your running system came from. If the commit cannot be determined, the updater stays quiet. It offers to install the newest version once; after that, new commits are detected normally. This can happen if your system was built from a dirty tree or from a commit older than the check can find.

## Options

Both the NixOS and Home Manager modules use the same options, except NixOS has `users` and Home Manager has `revision`. All options are optional and default-safe.

### NixOS

```
services.flake-updater.enable = true or false [default: false]
services.flake-updater.package = <package> [default: packages.<system>.flake-updater]
services.flake-updater.gtkPackage = <package> [default: packages.<system>.flake-updater-gtk]
services.flake-updater.panelPackage = <package> [default: packages.<system>.flake-updater-panel]
services.flake-updater.users = [ "user1" "user2" ] [default: [ ] (every member of wheel)]
services.flake-updater.settings.configuration = "hostname" or null [default: null]
services.flake-updater.settings.remote = "git@github.com:user/repo" or null [default: null]
services.flake-updater.settings.checkout = "/path/to/repo" or null [default: null]
services.flake-updater.settings.flakeDir = "path/inside/checkout" or null [default: null]
services.flake-updater.settings.branch = "main" or null [default: null]
services.flake-updater.settings.intervalMinutes = 5 to 10080 [default: 240]
services.flake-updater.settings.keepGenerations = 2 to 99 [default: 3]
services.flake-updater.settings.reviewUpdates = true or false [default: true]
services.flake-updater.settings.ui = "auto" or "gtk" or "panel" [default: "auto"]
services.flake-updater.settings.theme.<name> = "#rrggbb" or null [default: null (the built-in colour)]
```

The `users` list specifies which users can update. If empty, all members of the `wheel` group can. The daemon starts at the next login for those users.

### Home Manager

The same options as NixOS, except:

```
services.flake-updater.users = not available
services.flake-updater.revision = "git hash" or null [default: null, or the flake's own revision]
```

The `revision` is what the running generation was built from. It is written to `$out/flake-updater-revision` by `home.extraBuilderCommands` when not null. The default comes from the flake's `self.rev` or `self.dirtyRev` if available.

Both modules detect the flake revision from `self` or `inputs.self`. You do not need to set the option.

### Panel theme

The bundled panel reads colours from `services.flake-updater.settings.theme`. Both NixOS and Home Manager use the same option names and defaults. Here is the full example:

```nix
services.flake-updater = {
  enable = true;
  settings.checkout = "/home/alice/dotfiles";
  settings.theme = {
    cardBackground = "#1e1e2e";
    accentPrimary = "#89b4fa";
    textOnAccent = "#11111b";
  };
};
```

Only the colours you set change. The rest keep their built-in defaults. Values must be written as `#rrggbb`. An unknown colour name stops the rebuild, and so does a wrong value unless `ui = "gtk"`, where the theme is not used.

The theme applies to the panel only, on any desktop where the panel runs. With `ui = "auto"`, the panel runs on Hyprland; with `ui = "panel"`, it runs on any desktop. The GTK app follows the desktop's own theme and ignores the option, whether it runs on Hyprland with `ui = "gtk"` or on other desktops.

New colours show the next time the popup opens. A popup that is already open keeps the old colours.

| Colour | Default | Use |
|--------|---------|-----|
| `background` | `#16181d` | Inside of the folder and password fields |
| `cardBackground` | `#1e2127` | Background of the panel and the password prompt |
| `surface` | `#272b33` | Background of the summary list and tooltips |
| `border` | `#3b414d` | Border of the panel and the password prompt, progress bar track |
| `inputBorder` | `#7a8294` | Border of input fields, the checkbox and tooltips |
| `textPrimary` | `#f0f2f5` | Main text, normal button labels, icon buttons |
| `textSecondary` | `#aab1bf` | Details, section labels, quiet button labels |
| `textOnAccent` | `#ffffff` | Label on primary and destructive buttons |
| `accentPrimary` | `#2f6fe0` | Primary button, ticked checkbox, progress bar fill |
| `accentHover` | `#2a63c9` | Primary button under the pointer |
| `accentPressed` | `#2456b0` | Primary button while pressed |
| `accentNormal` | `#353b47` | Normal button |
| `controlHover` | `#424957` | Normal, quiet and icon buttons under the pointer |
| `controlPressed` | `#2c313b` | Normal, quiet and icon buttons while pressed |
| `accentDestructive` | `#c23b3b` | Destructive button (not shown today) |
| `destructiveHover` | `#ad3434` | Destructive button, hovered or pressed (not shown today) |
| `accentText` | `#8ab4ff` | Icon in informational and busy badges |
| `focusOutline` | `#8ab4ff` | Keyboard focus outline |
| `successText` | `#6fd39b` | Icon in success badges |
| `warningText` | `#f5c362` | Warning lines and the warning badge icon |
| `errorText` | `#ff9a94` | Error text, failed services, the error badge icon |
| `accentTint` | `#2a3344` | Background of informational and busy badges |
| `successTint` | `#26352f` | Background of success badges |
| `warningTint` | `#3a3529` | Background of warning badges |
| `errorTint` | `#3a3033` | Background of error badges |

Shades are not calculated: set `accentHover` and `accentPressed` together with `accentPrimary`, and `textOnAccent` when the accent is light.

For a light theme, change the text colours together with `background`, `cardBackground`, `surface`, `accentNormal`, `controlHover`, `controlPressed` and the four tints.

Keep `accentPrimary` different from `cardBackground` and `border`, or a ticked checkbox and the progress bar cannot be seen.

## Using it

### The popup

The popup appears when the remote has new commits. It shows how many commits and the first 5 commit subjects. Buttons are "Update now", and "Later" with options for 1 hour, 4 hours, or tomorrow at 09:00. When something would be removed, an unchecked "Clean up first" checkbox appears. When checked, minus and plus buttons let you choose how many generations to keep.

The daemon checks shortly after login and every 4 hours (or your configured interval). You can also manually check with `flake-updater check`.

### During update

A progress popup shows "Updating" with live progress. If the build takes a while, you can close the popup; the update continues in the background. If the update is building, you can cancel it.

### Review before installing

Once "Update now" finishes building, the update stops at "Ready to install" and shows the package diff, the size change, and whether a restart is needed. On Home Manager, no restart is ever needed. Choose "Install now", "Install at next boot" (NixOS only), or "Later" with the same three delays as the first popup. If your checkout has local changes, "Test changes" and "Switch to changes" stay available too, and "Switch to changes" skips this step. New commits on the remote drop the finished build; the normal update offer then returns.

Turn the review step off with `services.flake-updater.settings.reviewUpdates = false;` (on by default); an update then installs directly once it is built, as it always did.

### Battery and metered connections

Next to an update offer, a warning line shows if you are on battery (with the percentage, when known) or on a metered connection. It never removes or disables a button, and a running build keeps going if you unplug the charger. The warning is left out when the information is unavailable. Metered detection needs NetworkManager.

### Blockers

If your checkout has uncommitted changes, is on a different branch than the remote, or has commits not on the remote, the popup explains what is wrong and offers "Check again". You must fix the checkout before the update can proceed. The updater never modifies your files.

### After update

If the update succeeds, a summary popup shows:
- Packages added, removed and changed with version numbers
- Total size change
- All commits included
- Any services that failed to start

If the kernel, initrd or kernel modules changed, you can "Restart now" or "Later". With switch inhibitors (services that must keep running), the popup says the update takes effect after a restart.

If anything went wrong, an error message appears with "Retry" and "Roll back". Retry attempts the same update again. Roll back restores the previous system, or a generation you choose.

### Roll back

"Roll back" appears after every successful update or local switch that installed something, and stays available: it survives closing the popup, a passed test, starting another update, a daemon restart, and a reboot. When only the system you had before can be restored, it is restored at once. When there are more generations, you first choose which one, newest first, with its date and commit when known. Restoring a chosen generation keeps "Roll back" available, so you can choose another one. The undone update is not offered again. The offer moves to the next update or switch when one is installed, and ends after a roll back without a choice, or when the system was changed another way, for example by running `nixos-rebuild` or `home-manager switch` yourself. A roll back that needs a restart offers "Restart now" or "Later".

### History

"History" shows the last 50 updates, local switches and roll backs, newest first, including failed ones, with date, result, old and new commit, the package diff and size change, and the error if it failed. It is read-only, and available in both interfaces and from the command line with `flake-updater history [--json]`.

### Commands

```
flake-updater daemon                    Run the daemon
flake-updater status [--json]           View current status or JSON
flake-updater watch --json              Stream status changes as JSON (survives daemon restart)
flake-updater invoke <action>           Trigger any action (roll-back restores the previous system, roll-back-N generation N)
flake-updater check                     Check for updates (same as invoke check)
flake-updater update                    Start an update (same as invoke update)
flake-updater test                      Test local changes (same as invoke test)
flake-updater switch                    Switch to local changes (same as invoke switch)
flake-updater install [--at-boot]       Install a build that is ready for review (same as invoke install or install-at-boot)
flake-updater history [--json]          Show the update, switch and roll back history, or JSON
flake-updater show                      Open the popup (same as invoke show)
flake-updater setup [--configuration NAME] [--] [PATH]  Set up the folder
flake-updater update [--clean N]        Update with cleanup, keeping N generations
flake-updater clean [--keep N]          Cleanup without update, keeping N generations (default: keepGenerations)
```

Exit codes: 0 ok, 1 failure, 2 usage error, 3 daemon unreachable (10 s timeout), 4 action not valid now.

The daemon starts at login for all configured users. You can also start it with `flake-updater daemon`. To trigger a check, use `flake-updater check`.

### If you restart before updating

Nothing is lost. If an update was offered and you restart or log out before it was installed, the popup comes back at the next check after you log in again, usually within a minute or two. If a download or build was running, nothing was switched yet. The update is offered again, and Nix reuses what is already built.

If you chose "Later", the popup stays away until that time is over, also across a restart, unless the state directory was wiped in between (see [First start](#first-start)).

### First daemon start (after the first switch)

After you rebuild and switch to a system with the updater enabled, the daemon does not start until the next login. You can start it at once with `flake-updater status`, or wait for the next login. The setup popup appears if no folder is configured yet, unless you set options.

## Test and switch to local changes

The same uncommitted changes and unpushed commits that block a remote update can be tested and installed directly, on any branch or detached HEAD. The popup offers "Test changes" and "Switch to changes" whenever your checkout has such local work. They use the checkout exactly as it is, like `nixos-rebuild switch --flake .`. New files that are not tracked by git are left out and mentioned; run `git add` on them first. Neither action writes `flake.lock` or otherwise changes your checkout.

"Test changes" runs `nix flake check` and, if that passes, a full system build without activating it. Nothing is installed, and it stops at the first failure. "Switch to changes" builds the working tree and activates it through the same helper as a normal update; it is always allowed, even without a passing test, and shows a warning instead of a confirmation dialog when the changes were not tested.

From the command line:

```sh
flake-updater test     # Test local changes
flake-updater switch   # Switch to local changes
```

A "Flake Updater" entry in your application launcher runs `flake-updater show`, whatever your `settings.ui` is set to. On Hyprland, the panel is a floating window that opens centered on the screen. Drag it to move it, and close it with the cross in the top right corner or Escape.

## Clean-up

Cleanup removes old system generations before an update, optionally triggered by itself. It keeps the newest N generations (default 3). At least two generations always stay. You can choose any value from 2 to 99 when something would be removed.

On NixOS, cleanup protects the newest N, the profile's generation, the running and booted systems, and the rollback target. On Home Manager, cleanup protects the newest N, the profile's generation, and the rollback target. Cleanup never touches rollback records.

On NixOS, clean-up removes generations of the system profile. With standalone Home Manager, it removes generations of the Home Manager profile.

On NixOS, the session asks for your password once for cleanup, and once more for the switch. On Home Manager, cleanup needs no password. The daemon handles authentication.

### Boot menu

On systems with systemd-boot, the boot menu entries are rebuilt from the remaining generations, and stale files are removed. The menu is refreshed so that no entry points to a removed generation. On lanzaboote, all remaining generations are installed and unused files are cleared. With a malformed generation, lanzaboote skips the clearing but continues, so entries of removed generations stay in the menu but do not boot.

### Deleted unused packages

After removing old generations, garbage collection deletes unused packages from the Nix store. The count is shown as it runs. This cannot be undone.

### What is always kept

Cleanup protects the newest N generations, the profile's generation, the running system, the booted system, and the rollback target. If you run a specialisation, it is not recognised as the running system, so it is only kept while it is among the newest N.

### Difference from `nh clean`

`nh clean` removes auto GC roots named `result` and `result-*`, and keeps everything newer than its `--keep-since` timestamp. The flake-updater cleaner removes exact generations by number, but keeps any generation in a rollback record. Home Manager cleanup runs without root.

## Private repositories and inputs

### SSH remotes

If your flake is in a private repository reachable by SSH, the daemon uses the remote of your checkout, or falls back to `origin`. If you have no checkout, set:

```nix
services.flake-updater.settings.remote = "git@github.com:user/repo";
```

The SSH key must be in your user's `~/.ssh/` and registered with the SSH agent. The daemon starts when you log in, before the desktop, and picks up the ssh agent of your session when it fetches. The updater never asks for a passphrase.

If a fetch from an SSH remote without a port fails, the same address is tried once over HTTPS. If the SSH agent is not available, the check fails offline (no popup, retries later).

### Private inputs

If your flake has private inputs via SSH, the same applies: the updater runs `nix build` and `git` commands that resolve the inputs through your SSH agent.

If your flake has private inputs over HTTPS, set access tokens in `nix.conf` so that `nix build` can reach them. The updater inherits your user's nix configuration.

## Build and develop

### Building

```sh
nix build .#flake-updater        # Command line, daemon and helper
nix build .#flake-updater-gtk    # Desktop app
nix build .#flake-updater-panel  # Hyprland panel
```

There is no binary cache for this project. Each machine compiles it on the first install, after an update of the input, and when nixpkgs changes the Rust or GTK packages it uses.

### Developing

```sh
nix develop                      # All tools: cargo, clippy, GTK, linters. Also installs pre-commit hooks.
nix fmt                          # Format Nix files
cargo fmt                        # Format Rust code
nix flake check                  # All tests and lints (same as CI)
```

### Requirements for building

With `inputs.nixpkgs.follows`, your nixpkgs must provide Rust 1.92, libadwaita 1.5 and Quickshell 0.3 or newer.

The VM tests in `nix flake check` need KVM. CI runs them on Linux.

## Troubleshooting

### The first check takes a few minutes

Searching for the configuration folder and evaluating the flake both take time. After the first check, later checks are much faster. Preset the folder with `services.flake-updater.settings.checkout` or `remote` to skip the search and speed up the first check.

### "No configuration was found"

The search looks in common places and in subdirectories of your home. If the flake is elsewhere, use `flake-updater setup` to pick it, or set `services.flake-updater.settings.checkout` or `remote`.

### "The remote could not be reached"

No network connection, or the remote URL is wrong. Check that the URL is correct and that you can reach it with `git ls-remote <url>`. For private repositories, check that your SSH key is in `~/.ssh/` and that the agent can access it.

### "The running system matches no known commit"

The system was built from a commit too old to find, or from a dirty tree. This is not an error; the updater offers to install the newest version once. After the first update, the daemon has a known commit and finds all future updates normally.

### Password dialog does not appear

On Hyprland without a running password agent (e.g. polkit-gnome), the panel asks for the password in a text field after you press "Continue". On GNOME and COSMIC, the native password dialog should appear. If it does not, check that your session has a D-Bus session bus and that polkit is set up.

### Nothing happens after I press "Update now"

The password dialog is waiting or hidden behind another window. Check that your session has a D-Bus session bus and that polkit is set up. On Hyprland without a running password agent (e.g. polkit-gnome), the panel asks for the password in a text field after you press "Continue". On GNOME and COSMIC, the native password dialog should appear.

### The popup is very slow or unresponsive

If the daemon is busy checking or building, the popup may be slow. Wait for the build to finish, or use `flake-updater status` on the command line to see what is happening.

### Cleanup removed too many generations

Cleanup only removes the exact generations you approved. If cleanup fails, buttons let you Retry, Update without clean-up, or Close. Failed cleanup never continues by itself.

A finished clean-up cannot be undone.

### Build failed

Check the error message in the popup. Common causes are a syntax error in `flake.nix`, a missing dependency, or a timeout building a package. Fix the error in your flake and retry.

### "No generations were removed"

The generations existed, but `nix-env --delete-generations` failed, or no generations were marked for removal. The generations were restored. Check that your disk has space and your Nix store is not corrupted.

### "The boot menu could not be refreshed"

Cleanup removed the generations, but switch-to-configuration boot failed. The generations were restored to prevent being unbootable. Check that your disk has space and your Nix store is not corrupted.

### Rollback does not work

Roll back sets the profile back to the system from before the update, or to the generation you chose, and switches to it. On NixOS it needs your password; on Home Manager it acts at once, since there is no password prompt, so going back from an unwanted roll back there means running `home-manager switch` yourself. The helper itself checks that the system was not changed another way, both before asking for the password and again when it runs. If that check fails, or the rollback record is missing or corrupted (for example after the root partition was wiped), "Roll back" says it is no longer available and nothing is changed. Rebuilding your system from your flake is the fallback.

## License

MIT
