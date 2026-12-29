# Jamb

Jamb is a Wayland desktop in Rust for Fedora Silverblue. It has a compositor on
[Smithay](https://github.com/Smithay/smithay), and a bar and apps in [iced](https://github.com/iced-rs/iced). A jamb
is the upright side of a window frame.

Jamb is in an early state and made for one computer, a ThinkPad T590. Issues and pull requests are off. The license
permits forks.

## Crates

| Crate | Content |
|:--|:--|
| `jamb-desk` | The model of the outputs, workspaces and windows |
| `jamb-control` | The messages between the compositor and the other programs |
| `jamb-look` | The colors and sizes that all programs share |
| `jamb-widgets` | The parts in iced that the components share |
| `jamb-apps` | The apps on the computer, from their desktop files |
| `jamb-compositor` | The compositor on Smithay |
| `jamb-bar` | The bar with the workspaces, the window names, the sound, the battery and the clock |
| `jamb-controls` | The panels for the network, Bluetooth, the sound, and the power with the screen |
| `jamb-sound` | The sound devices and the apps that play, from PipeWire |
| `jamb-status` | The battery, the power mode, the brightness, the network, Bluetooth and the music |
| `jamb-launcher` | The launcher, the window list and the key list |
| `jamb-lock` | The lock screen, which checks the password with PAM |
| `jamb-notifications` | The cards with notifications, and the panel of the clock with the month and the list |
| `jamb-portal` | The backend for `xdg-desktop-portal`, which shares a screen or a window with an app through PipeWire |
| `jamb-prompt` | The dialog for the passwords of administrators, the keyring, SSH keys, GnuPG, VPNs, networks with an account and encrypted drives. It also mounts the drives |

`third-party/iced` has the changed crates of iced, with a patch and a reason for each change.

## Build

The compositor links to C libraries, which the container in `packaging/Containerfile` has.

```bash
podman build -t jamb-build -f packaging/Containerfile packaging
podman run --rm -v "$PWD:/source:z" -w /source jamb-build cargo test --locked
```

`jamb-compositor --window` runs in a window of another desktop. `packaging/build.sh OUT` makes the RPM packages of the last
commit. CI does the same for each commit, and its run has them as the file `packages`.

The compositor, the bar, the notifications and the program that waits for password requests may use 200 MB together,
with ten open windows. `packaging/installed.sh PACKAGES` installs the packages in the container and measures this. It also
tests the cards of short notifications and the clipboard of the components. CI runs it for each commit.

## Test with random input

Some faults need two events at almost the same time, such as a click on a window that is just closing. A test finds them
with random clicks, keys, apps, monitors and notifications for the installed packages:

```bash
podman run --rm --init -v "$PWD:/source:z" -v "$PWD/packages:/packages:z" -e CARGO_TARGET_DIR=/source/target \
  -e JAMB_SEED=1 -e JAMB_MINUTES=30 jamb-build /source/packaging/installed.sh /packages random
```

It fails if a program of Jamb crashes or ends, if the compositor draws nothing, if the password does not open the lock
screen, or if something stays on the screen after the end of all apps. The folder `target/tmp/random-SEED` then has the list of
actions with their times, and the messages of all programs. Another seed gives other actions. The same seed does not
repeat a run exactly, because the programs do not always answer at the same speed. CI does not run this test.

## Try it in a window

Jamb also runs as a window of another desktop. A toolbox is enough for this, so the system itself does not change:

```bash
toolbox create jamb
toolbox run -c jamb sudo dnf install dbus-daemon ./jamb-*.x86_64.rpm
toolbox run -c jamb dbus-run-session jamb-compositor
```

The same `dnf install` with newer packages updates Jamb.

GNOME asks whether Jamb may have all shortcuts, and Super+Esc returns them to GNOME. The launcher lists only the apps in
the toolbox, and a notification reports an app that does not open. The account there has no password, so any text opens
the lock screen. Super+Shift+Esc closes the window.

## Panels

A click on an icon in the bar opens its panel. The arrow keys move in it and change a level by 5%, Enter does the
selected row, and Escape closes the panel. Delete, or a click with the right button, removes a saved Wi-Fi network or a
paired device.

- **Network:** the cable, the saved VPN connections and the Wi-Fi networks. A click connects or disconnects one, and a
  field for the password opens below a new network. A new network with an account, such as `eduroam`, opens the password
  dialog. If the network has a login page, its row says "login needed", and a click opens the page.
- **Bluetooth:** the paired devices with their batteries, and a search for new ones. A click connects or disconnects a
  device, or pairs with a new one.
- **Sound:** the volume, the output and the microphone, and the volume of each app that plays.
- **Power:** the battery, the brightness and the power mode, and the switches for the dark colors and for a screen that
  stays on. Lock, suspend, log out, restart and power off are below them.

While the panel is open, each row keeps its place. A new network comes below the others, and one that is gone stays as
"out of range" until you open the panel again. Until its service answers, a panel shows gray shapes in the places of its
rows. It remembers the kinds of these rows, without any names, in `~/.cache/jamb`.

A dot beside the clock means a new notification. A click on the clock opens the month and the list of notifications. The
cup is in the bar only while the screen stays on, and a click on it ends that.

The change between light and dark also reaches the apps, through the setting `color-scheme` of GNOME. A GNOME session of
the same user has the same setting.

## Passwords

A dialog opens when a program needs the rights of an administrator, or a password of the keyring, of an SSH key, of
GnuPG, of a VPN, of a network with an account or of an encrypted drive. It names the program, the network or the drive
that needs the password. The rest of the screen is dark and does nothing until the dialog closes, and Escape cancels it.
It stays open behind the lock screen.

The dialog replaces the one of GNOME Shell, and uses the same services: `polkit` for the rights,
`org.gnome.keyring.SystemPrompter` for the keyring, SSH keys and GnuPG, the secret agent of NetworkManager for networks
and VPNs, and `org.gtk.MountOperationHandler` for drives that an app opens. While Jamb runs in a window of another desktop, that
desktop shows its own dialogs. The keyring does not say which app wants a password, so the dialog names only the
keyring.

Each kind of VPN has a program that knows its questions, such as the one in `NetworkManager-openvpn-gnome`. Jamb needs
that package too, not only the one without `-gnome`. If a VPN connects by itself, a notification comes first, and a
click on it opens the dialog. A new password goes to the keyring only after the VPN has connected.

## Networks with an account

Universities and companies often have a Wi-Fi network where each person has a username and a password. The dialog asks
for both when you click such a network for the first time. The username must have a domain, as in `name@example.org`.
Jamb sends the password only if an authority that Fedora trusts has signed the certificate of the network, and if the
certificate belongs to that domain. An access point that only copies the name of the network fails this check.

Some institutions sign their certificate themselves or use another domain in it. Then the dialog says that the
certificate does not fit, and the installer of the institution has to add the network. The same goes for a network that
wants a certificate of yours instead of a password. Only an administrator can read why a login failed, so the dialog of
another user names both possible reasons, the login and the certificate.

The password goes to the keyring, and only your user can use the connection. For a network that an installer added, the
dialog opens when the password is missing or no longer works, and the password stays where the installer put it. This
also works for a cable with an account. If such a network connects by itself, a notification comes first, as for a VPN.

## Drives

Jamb mounts a drive when you plug it in, and a notification says that it is ready. A click on it opens the drive. For an
encrypted drive, the dialog asks for the password first. While the session is locked, nothing happens until you unlock
it. A drive that was there before the session gets no dialog and no notification. Jamb mounts it if it is not encrypted
or if the keyring has its password.

Files ejects a drive. If a program still uses the drive, the dialog names the program.

## X11 apps

Some apps support only X11. Their windows appear like all others, through
[xwayland-satellite](https://github.com/Supreeeme/xwayland-satellite). It starts with the first X11 app and then needs
about 32 MB. X11 apps can read the keys of each other, but not those of Wayland apps.

## More than one monitor

Each monitor shows one workspace. If you unplug a monitor, its windows wait on their workspace. They are back in their places
when you connect it again.

If you close the lid of the laptop while a monitor is connected, the screen of the laptop turns off and the session goes on.
Without a monitor, `logind` suspends the computer, also when you unplug the monitor while the lid is closed.

## After a crash

If the compositor crashes, all apps end with it. The session then starts again behind the lock screen, and Jamb opens the same
apps, each one once. For 30 seconds, a new window gets the place, the workspace and the state of an earlier window of its app.
Jamb does not restore the documents in the windows, because only the app knows them. After a second crash within a minute, the
login screen appears.

`$XDG_RUNTIME_DIR/jamb-session.toml` has the apps and the places of their windows, but not their titles. It is in the memory of
the computer, and the end of the session removes it.

## Test of suspend and resume

`scripts/suspend-test.sh` suspends the computer 50 times in a row, or as often as its argument says. A clock wakes the computer
after 20 seconds. The script measures the time until the Wi-Fi is connected again, and reports each time over five seconds. It
ends early if Jamb crashes, if the computer does not sleep, or if the Wi-Fi does not come back.

It runs in a terminal of a Jamb session and asks for the password of an administrator, because the clock needs it. The lock
screen appears at each suspend, and the script continues behind it. All times are in `~/jamb-suspend-test.csv`.

## Keys

| Keys | Action |
|:--|:--|
| Super+Space | Open the launcher with the windows, the apps and the actions |
| Super+Tab | List the windows |
| Super+/ | List all keys |
| Super+M | List the notifications |
| Super+D | Change between light and dark |
| Super+Enter | Open a terminal |
| Super+Q | Close the window |
| Super+N | Hide the window |
| Super+H, J, K, L | Move the focus |
| Super+arrow keys | Place the window in a half, a third or a quarter, or maximize it |
| Super+1 to Super+9 | Show a workspace |
| Super+Shift+1 to Super+Shift+9 | Move the window to a workspace |
| Super+Esc | Lock the screen |
| Super+Shift+Esc | Log out |
| Volume and brightness keys | Change the level by 5%, also on the lock screen |
| Mute keys | Turn the sound or the microphone off or on, also on the lock screen |

Each action in the launcher shows its keys. The file `~/.config/jamb/compositor.toml` changes the keys, the scale and
the touchpad. It also has the minutes without input until each of these steps, and 0 turns a step off:

```toml
[idle]
dim = 4
lock = 5
off = 1      # after the lock
suspend = 15 # only on the battery
```

The file `~/.config/jamb/appearance.toml` has the colors and the background picture, a JPEG, PNG or WebP file:

```toml
scheme = "dark" # or "light"
picture = "~/Pictures/mountains.jpg"
```

## License

Jamb has the [Apache License 2.0](LICENSE). Its icons are from [Lucide](https://lucide.dev), with [their own
licenses](third-party/lucide/LICENSE).