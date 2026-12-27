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

## Build

The compositor links to C libraries, which the container in `packaging/Containerfile` has.

```bash
podman build -t jamb-build -f packaging/Containerfile packaging
```

## License

Jamb has the [Apache License 2.0](LICENSE).
