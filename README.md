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
| `jamb-compositor` | The compositor on Smithay |
| `jamb-bar` | The bar with the workspaces, the window names and the clock |

`third-party/iced` has the changed crates of iced, with a patch and a reason for each change.

## Build

The compositor links to C libraries, which the container in `packaging/Containerfile` has.

```bash
podman build -t jamb-build -f packaging/Containerfile packaging
podman run --rm -v "$PWD:/source:z" -w /source jamb-build cargo test --locked
```

`jamb-compositor --window` runs in a window of another desktop, and `packaging/build.sh` makes the RPM packages.

## Keys

| Keys | Action |
|:--|:--|
| Super+Return | Open a terminal |
| Super+Q | Close the window |
| Super+N | Hide the window |
| Super+H, J, K, L | Move the focus |
| Super+arrow keys | Place the window in a half, a third or a quarter, or maximize it |
| Super+1 to Super+9 | Show a workspace |
| Super+Shift+1 to Super+Shift+9 | Move the window to a workspace |
| Super+Shift+Escape | Log out |

The file `~/.config/jamb/compositor.toml` changes the keys, the scale and the touchpad.

## License

Jamb has the [Apache License 2.0](LICENSE).
