//! The programs that know which passwords a tunnel needs. Each plugin of `NetworkManager` for a virtual private network has
//! one of its own. Most of them only describe the fields, and some open a window themselves.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;

use anyhow::{Context, Result, bail, ensure};
use futures::channel::oneshot;

use crate::wire::{Field, Secret};

/// The folders with the descriptions of the plugins. The administrator can replace one of the system.
const FOLDERS: [&str; 2] = ["/etc/NetworkManager/VPN", "/usr/lib/NetworkManager/VPN"];

/// The group with the text for the user, in the output of a helper that describes its fields.
const FORM: &str = "VPN Plugin UI";
const VERSION: &str = "2";

/// The names of the groups with their keys and values, in the order of the file.
type Groups = Vec<(String, HashMap<String, String>)>;

#[derive(Debug, PartialEq, Eq)]
pub struct Helper {
    program: PathBuf,
    /// It describes the fields, and opens no window.
    describes: bool,
    takes_hints: bool,
}

/// The facts of a connection that its helper needs.
#[derive(Debug, Default)]
pub struct Tunnel {
    pub id: String,
    pub name: String,
    pub service: String,
    pub data: HashMap<String, String>,
    pub secrets: HashMap<String, Secret>,
    pub hints: Vec<String>,
    pub may_ask: bool,
    /// The saved passwords are wrong.
    pub is_new: bool,
}

/// The passwords that a helper knows, and those that it needs.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Form {
    pub text: String,
    pub known: Vec<(String, Secret)>,
    pub missing: Vec<(String, Field)>,
}

impl Helper {
    /// Finds the helper of a service.
    pub fn find(service: &str) -> Option<Self> {
        FOLDERS.iter().find_map(|folder| Self::find_in(Path::new(folder), service))
    }

    fn find_in(folder: &Path, service: &str) -> Option<Self> {
        let files = fs::read_dir(folder).ok()?.filter_map(|entry| Some(entry.ok()?.path()));
        let mut files: Vec<PathBuf> =
            files.filter(|path| path.extension().is_some_and(|it| it == "name")).collect();
        files.sort();
        files.iter().find_map(|path| Self::read(&fs::read_to_string(path).ok()?, service))
    }

    fn read(file: &str, service: &str) -> Option<Self> {
        let groups: HashMap<String, HashMap<String, String>> = groups(file).into_iter().collect();
        let plugin = groups.get("VPN Connection")?;
        let aliases = plugin.get("aliases").into_iter().flat_map(|names| names.split(';'));
        plugin
            .get("service")
            .map(String::as_str)
            .into_iter()
            .chain(aliases)
            .find(|it| *it == service)?;
        let desktop = groups.get("GNOME")?;
        let program = PathBuf::from(desktop.get("auth-dialog")?);
        let is_set = |name| desktop.get(name).is_some_and(|value| value == "true");
        program.is_absolute().then(|| Self {
            describes: is_set("supports-external-ui-mode"),
            takes_hints: is_set("supports-hints"),
            program,
        })
    }

    /// Returns true if the helper opens a window of its own.
    pub const fn has_window(&self) -> bool {
        !self.describes
    }

    /// Runs the helper. It ends early if nothing waits for its result any more. Without a result, the user has refused.
    pub async fn run(&self, tunnel: &Tunnel) -> Result<Option<Form>> {
        let mut command = Command::new(&self.program);
        command.args(["-u", &tunnel.id, "-n", &tunnel.name, "-s", &tunnel.service]);
        if self.describes {
            command.arg("--external-ui-mode");
        }
        if tunnel.may_ask {
            command.arg("-i");
        }
        if tunnel.is_new {
            command.arg("-r");
        }
        if self.takes_hints {
            command.args(tunnel.hints.iter().flat_map(|hint| ["-t", hint]));
        }
        let process = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn();
        let mut process = Process(process.context("The helper did not start")?);
        let input = process.0.stdin.take().context("The helper has no input")?;
        let output = process.0.stdout.take().context("The helper has no output")?;
        let (details, describes) = (details(tunnel), self.describes);
        let (sender, receiver) = oneshot::channel();
        thread::spawn(move || _ = sender.send(talk(input, output, &details, describes)));
        let output = receiver.await.context("The helper gave no answer")??;
        let status = process.0.wait()?;
        if self.describes {
            return form(&output).map(Some);
        }
        Ok(status.success().then(|| Form { known: pairs(&output), ..Form::default() }))
    }
}

/// A helper ends with the request.
struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        // It can have ended by itself.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Returns the lines with the settings of a connection.
fn details(tunnel: &Tunnel) -> String {
    let data = tunnel.data.iter().map(|(name, value)| ("DATA", name, value));
    let secrets = tunnel.secrets.iter().map(|(name, value)| ("SECRET", name, &value.0));
    let mut lines = String::new();
    for (kind, name, value) in data.chain(secrets) {
        lines += &[kind, "_KEY=", name, "\n", kind, "_VAL=", value, "\n\n"].concat();
    }
    lines + "DONE\n\n"
}

/// Sends the settings, and reads the whole output.
fn talk(
    mut input: impl Write,
    mut output: impl Read,
    details: &str,
    describes: bool,
) -> io::Result<String> {
    input.write_all(details.as_bytes())?;
    input.flush()?;
    let mut text = Vec::new();
    let mut part = [0; 4096];
    let mut is_told = describes;
    loop {
        let length = output.read(&mut part)?;
        if length == 0 {
            return Ok(String::from_utf8_lossy(&text).into_owned());
        }
        text.extend_from_slice(part.get(..length).unwrap_or_default());
        // A helper with a window waits for this after its last password, which two empty lines follow.
        if !is_told && (text.ends_with(b"\n\n\n") || text == b"\n\n") {
            is_told = true;
            // It can have ended already.
            let _ = input.write_all(b"QUIT\n\n").and_then(|()| input.flush());
        }
    }
}

/// Reads the output of a helper with a window, in which a name and its password are on two lines.
fn pairs(output: &str) -> Vec<(String, Secret)> {
    let lines: Vec<&str> = output.lines().collect();
    let (pairs, _) = lines.as_chunks::<2>();
    let pairs = pairs.iter().filter(|[name, _]| !name.is_empty());
    pairs.map(|[name, value]| ((*name).to_owned(), Secret((*value).to_owned()))).collect()
}

/// Reads the output of a helper that describes its fields.
fn form(output: &str) -> Result<Form> {
    let mut form = Form::default();
    if output.trim().is_empty() {
        // The connection needs no password.
        return Ok(form);
    }
    let mut is_known = false;
    for (name, values) in groups(output) {
        let text = |key: &str| values.get(key).cloned().unwrap_or_default();
        let is_set = |key: &str| values.get(key).is_some_and(|value| value == "true");
        if name == FORM {
            is_known = true;
            ensure!(text("Version") == VERSION, "The helper has an unknown version");
            form.text = text("Description");
        } else if is_set("ShouldAsk") {
            let is_secret = is_set("IsSecret") && !is_set("ForceEcho");
            let label = text("Label").trim_end_matches(':').to_owned();
            let value = Secret(text("Value"));
            form.missing.push((name, Field { label, value, is_secret, is_optional: false }));
        } else if !text("Value").is_empty() {
            form.known.push((name, Secret(text("Value"))));
        }
    }
    if !is_known {
        bail!("The output of the helper is unknown");
    }
    Ok(form)
}

/// Reads a file with groups of keys and values, as `GLib` writes it.
fn groups(file: &str) -> Groups {
    let mut groups = Groups::new();
    for line in file.lines().map(str::trim_start) {
        if let Some(name) =
            line.strip_prefix('[').and_then(|line| line.trim_end().strip_suffix(']'))
        {
            groups.push((name.to_owned(), HashMap::new()));
        } else if !line.starts_with('#')
            && let Some((key, value)) = line.split_once('=')
            && let Some((_, values)) = groups.last_mut()
        {
            values.insert(key.trim_end().to_owned(), unescape(value.trim_start()));
        }
    }
    groups
}

fn unescape(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    let mut letters = value.chars();
    while let Some(letter) = letters.next() {
        if letter != '\\' {
            text.push(letter);
            continue;
        }
        match letters.next() {
            Some('s') => text.push(' '),
            Some('n') => text.push('\n'),
            Some('t') => text.push('\t'),
            Some('r') => text.push('\r'),
            other => text.extend(other),
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const OPENVPN: &str = "[VPN Connection]\nname=openvpn\nservice=org.example.openvpn\n\n[GNOME]\n\
        auth-dialog=/usr/libexec/dialog\nsupports-external-ui-mode=true\nsupports-hints=true\n";

    fn secret(text: &str) -> Secret {
        Secret(text.into())
    }

    #[test]
    fn a_service_has_a_helper() {
        let helper = Helper::read(OPENVPN, "org.example.openvpn").unwrap();
        assert_eq!(helper.program, Path::new("/usr/libexec/dialog"));
        assert!(helper.describes && helper.takes_hints);
        assert_eq!(Helper::read(OPENVPN, "org.example.vpnc"), None);
        let other = "[VPN Connection]\nservice=one\naliases=two;three\n[GNOME]\nauth-dialog=/a\n";
        assert!(Helper::read(other, "three").unwrap().has_window());
        // A plugin without a program for the desktop has no helper, and a relative path is not safe.
        assert_eq!(Helper::read("[VPN Connection]\nservice=one\n", "one"), None);
        assert_eq!(Helper::read(&other.replace("/a", "a"), "one"), None);
        assert_eq!(Helper::find_in(Path::new("/nothing"), "one"), None);
    }

    #[test]
    fn a_form_has_known_and_missing_passwords() {
        let output = "[VPN Plugin UI]\nVersion=2\nDescription=You need\\na password\nTitle=Log in to “A”\n\n\
            [password]\nValue=\\sold\\\\\nLabel=Password:\nIsSecret=true\nShouldAsk=true\nForceEcho=false\n\n\
            [cert-pass]\nValue=known\nLabel=Certificate password\nIsSecret=true\nShouldAsk=false\n\n\
            [http-proxy-password]\nValue=\nLabel=Proxy\nIsSecret=true\nShouldAsk=false\n\n\
            [challenge-response]\nValue=\nLabel=Code\nIsSecret=true\nShouldAsk=true\nForceEcho=true\n";
        let form = form(output).unwrap();
        assert_eq!(form.text, "You need\na password");
        assert_eq!(form.known, [("cert-pass".into(), secret("known"))]);
        let [(name, password), (_, code)] = &*form.missing else { panic!("{form:?}") };
        assert_eq!((&**name, &*password.label), ("password", "Password"));
        assert_eq!((&password.value, password.is_secret), (&secret(" old\\"), true));
        assert!(!code.is_secret);
    }

    #[test]
    fn a_form_can_be_empty_or_wrong() {
        assert_eq!(form("\n").unwrap(), Form::default());
        assert!(form("error\n").is_err());
        assert!(form("[VPN Plugin UI]\nVersion=3\n").is_err());
    }

    /// Runs a script as a helper.
    fn run(script: &str, describes: bool) -> Result<Option<Form>> {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("helper");
        fs::write(&program, format!("#!/bin/bash\n{script}\n")).unwrap();
        fs::set_permissions(&program, Permissions::from_mode(0o700)).unwrap();
        let tunnel = Tunnel {
            id: "7".into(),
            name: "Work".into(),
            data: HashMap::from([("user".into(), "ada".into())]),
            secrets: HashMap::from([("password".into(), secret("old"))]),
            hints: vec!["code".into()],
            may_ask: true,
            ..Tunnel::default()
        };
        zbus::block_on(Helper { program, describes, takes_hints: true }.run(&tunnel))
    }

    #[test]
    fn a_helper_receives_the_connection() {
        let script = r#"while read -r line; do [ "$line" = DONE ] && break; all+="$line "; done
            printf '[VPN Plugin UI]\nVersion=2\nDescription=%s\n' "$all$*""#;
        let form = run(script, true).unwrap().unwrap();
        let expected = "DATA_KEY=user DATA_VAL=ada  SECRET_KEY=password SECRET_VAL=old  \
            -u 7 -n Work -s  --external-ui-mode -i -t code";
        assert_eq!(form.text, expected);
    }

    #[test]
    fn a_helper_with_a_window_waits_for_the_end() {
        let script = r#"while read -r line; do [ "$line" = DONE ] && break; done
            printf 'password\nnew one\n\n\n'
            while read -r line; do [ "$line" = QUIT ] && exit 0; done; exit 3"#;
        let form = run(script, false).unwrap().unwrap();
        assert_eq!(form.known, [("password".into(), secret("new one"))]);
        assert_eq!(run("exit 1", false).ok().flatten(), None);
    }
}
