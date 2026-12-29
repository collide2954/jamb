# Changes to iced

Jamb draws its components with [iced](https://github.com/iced-rs/iced) 0.14. This folder has the crates of iced that Jamb changes, and two libraries of iced: cosmic-text for text and softbuffer for software windows. `Cargo.toml` puts them in the place of the official releases.

- `crates.txt` names each changed crate, with its version and its digest on crates.io.
- `patches` has one file for each change. The first line of a patch says what it changes, and the text below gives the reason.
- The other folders are the official releases with the patches. `scripts/iced-patches.sh build` writes them, so nobody edits them by hand. The checks compare them with the patches.

## Change a patch

1. Run `scripts/iced-patches.sh open FOLDER`. It writes a Git repository with the releases and one commit for each patch.
2. Commit the change in that folder, or change a commit.
3. Run `scripts/iced-patches.sh save FOLDER`. It writes the patches and the crates.

For a new version of iced, change the versions and the digests in `crates.txt` first. A patch that the new version contains already does not apply. Delete it.

## Patches

| Patch | Origin |
|:--|:--|
| Draw all of the changed parts in the software renderer | [genie](https://github.com/collide2954/genie), commit a133bfe |
| Compare the shapes of a canvas one by one in the software renderer | [genie](https://github.com/collide2954/genie), commit 110c167 |
| Draw a window again after a program changes its size | Jamb |
| Use a variable font for each weight that it contains | [cosmic-text](https://github.com/pop-os/cosmic-text/pull/486), which has it since version 0.18 |
| Keep the opacity of a software window on Wayland | Jamb |
| Draw a software window completely after its background changes | Jamb |
| Receive events without a deprecated method | Jamb |
| Hide a password also between two events | Jamb |
| Use the infinity of the type f32 in a pick list | Jamb |
| Close a window that is still opening | Jamb |
| Keep one clipboard until the end of the program | Jamb |
| Return an error if the event loop fails | Jamb |

iced has the MIT License. Refer to [LICENSE](LICENSE). cosmic-text and softbuffer have the MIT License or the Apache License 2.0, with both texts in their folders.
