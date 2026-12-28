//! The installed apps, from the desktop files of the freedesktop.org standard.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{env, fs};

/// The name of this desktop in the keys `OnlyShowIn` and `NotShowIn`.
const DESKTOP: &str = "jamb";

/// The terminal for apps without a window.
const TERMINAL: [&str; 3] = ["ptyxis", "--new-window", "--"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    /// The name of the desktop file without its extension.
    pub id: String,
    pub name: String,
    /// The generic name and the keywords.
    pub words: Vec<String>,
    /// The program with its arguments.
    pub program: Vec<String>,
    /// The ID of its windows if it differs from `id`, as for many X11 apps.
    pub window_class: Option<String>,
}

/// Returns the app of a window.
pub fn find<'a>(app_id: &str, apps: &'a [App]) -> Option<&'a App> {
    let by_id = || apps.iter().find(|app| app.id.eq_ignore_ascii_case(app_id));
    let is_class = |class: &String| class.eq_ignore_ascii_case(app_id);
    let by_class = || apps.iter().find(|app| app.window_class.as_ref().is_some_and(is_class));
    by_id().or_else(by_class)
}

/// Returns the name of the app of a window, or else the last part of the ID of the window.
pub fn name_of(app_id: &str, apps: &[App]) -> String {
    find(app_id, apps).map_or_else(
        || app_id.rsplit('.').next().unwrap_or_default().to_owned(),
        |app| app.name.clone(),
    )
}

/// The languages of the user, as the names of the keys in a desktop file have them. The best one is first.
#[derive(Clone, Debug, Default)]
pub struct Languages(Vec<String>);

impl Languages {
    pub fn of_user() -> Self {
        let variables = ["LC_ALL", "LC_MESSAGES", "LANG"];
        let set = variables.iter().filter_map(|name| env::var(name).ok());
        Self::new(&set.into_iter().find(|value| !value.is_empty()).unwrap_or_default())
    }

    /// Reads a locale such as `de_AT.UTF-8`, which gives `de_AT` and `de`.
    fn new(locale: &str) -> Self {
        let locale = locale.split(['.', '@']).next().unwrap_or_default();
        let language = locale.split('_').next().unwrap_or_default();
        let mut all = vec![locale.to_owned(), language.to_owned()];
        all.dedup();
        all.retain(|name| !matches!(name.as_str(), "" | "C" | "POSIX"));
        Self(all)
    }
}

/// Reads all apps that the user can start, sorted by their names.
pub fn load(languages: &Languages) -> Vec<App> {
    let mut apps = read(&folders(), languages);
    apps.retain(|app| app.program.first().is_some_and(|program| is_installed(program)));
    apps
}

fn folders() -> Vec<PathBuf> {
    let home = || PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(".local/share");
    let own = env::var_os("XDG_DATA_HOME").map_or_else(home, PathBuf::from);
    let shared = env::var_os("XDG_DATA_DIRS").filter(|folders| !folders.is_empty());
    let shared = shared.unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let all = std::iter::once(own).chain(env::split_paths(&shared));
    all.map(|folder| folder.join("applications")).collect()
}

/// Reads the apps of some folders. A file hides the files with the same name in later folders.
fn read(folders: &[PathBuf], languages: &Languages) -> Vec<App> {
    let mut found = BTreeMap::new();
    for folder in folders {
        collect(folder, "", languages, &mut found);
    }
    let mut apps: Vec<App> = found.into_values().flatten().collect();
    apps.sort_by_cached_key(|app| app.name.to_lowercase());
    apps
}

fn collect(
    folder: &Path,
    prefix: &str,
    languages: &Languages,
    found: &mut BTreeMap<String, Option<App>>,
) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, name) = (entry.path(), entry.file_name());
        let name = name.to_string_lossy();
        if let Some(id) = name.strip_suffix(".desktop") {
            let id = format!("{prefix}{id}");
            if !found.contains_key(&id)
                && let Ok(text) = fs::read_to_string(&path)
            {
                let app = parse(&id, &text, languages);
                found.insert(id, app);
            }
        } else if path.is_dir() {
            collect(&path, &format!("{prefix}{name}-"), languages, found);
        }
    }
}

fn is_installed(program: &str) -> bool {
    let exists = |path: &Path| path.is_file();
    if program.contains('/') {
        return exists(Path::new(program));
    }
    let folders = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&folders).any(|folder| exists(&folder.join(program)))
}

/// Reads one desktop file. The result is empty for a file that a launcher does not show.
fn parse(id: &str, text: &str, languages: &Languages) -> Option<App> {
    let entry: BTreeMap<&str, &str> = text
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[Desktop Entry]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim(), value.trim()))
        .collect();
    let is_true = |key: &str| entry.get(key) == Some(&"true");
    let names_desktop = |key: &str| {
        entry.get(key).map(|list| list.split(';').any(|name| name.eq_ignore_ascii_case(DESKTOP)))
    };
    let hidden = is_true("Hidden")
        || is_true("NoDisplay")
        || entry.get("Type") != Some(&"Application")
        || names_desktop("OnlyShowIn") == Some(false)
        || names_desktop("NotShowIn") == Some(true);
    if hidden {
        return None;
    }

    let localized = |key: &str| {
        let translated = languages.0.iter().find_map(|name| entry.get(&*format!("{key}[{name}]")));
        translated.or_else(|| entry.get(key)).map(|value| unescape(value))
    };
    let name = localized("Name")?;
    let generic = localized("GenericName");
    let keywords = localized("Keywords").unwrap_or_default();
    let keywords = keywords.split(';').map(str::to_owned);
    let words = generic.into_iter().chain(keywords).filter(|word| !word.is_empty()).collect();
    let mut program = program(&unescape(entry.get("Exec")?), &name);
    if program.is_empty() {
        return None;
    }
    if is_true("Terminal") {
        program.splice(0..0, TERMINAL.map(str::to_owned));
    }
    let window_class = entry.get("StartupWMClass").filter(|class| !class.is_empty());
    let window_class = window_class.map(|class| unescape(class));
    Some(App { id: id.to_owned(), name, words, program, window_class })
}

/// Replaces the escape sequences of a value.
fn unescape(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    let mut letters = value.chars();
    while let Some(letter) = letters.next() {
        if letter != '\\' {
            result.push(letter);
            continue;
        }
        match letters.next() {
            Some('s') => result.push(' '),
            Some('n') => result.push('\n'),
            Some('t') => result.push('\t'),
            Some('r') => result.push('\r'),
            Some('\\') | None => result.push('\\'),
            Some(other) => result.extend(['\\', other]),
        }
    }
    result
}

/// Splits the value of `Exec` into the program and its arguments. The launcher opens no files, so the codes for files
/// are left out.
fn program(exec: &str, name: &str) -> Vec<String> {
    let mut program = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    let mut letters = exec.chars();
    while let Some(letter) = letters.next() {
        match letter {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            '\\' if quoted => word.get_or_insert_default().extend(letters.next()),
            '%' => match letters.next() {
                Some('%') => word.get_or_insert_default().push('%'),
                Some('c') => word.get_or_insert_default().push_str(name),
                _ => {}
            },
            letter if letter.is_whitespace() && !quoted => program.extend(word.take()),
            letter => word.get_or_insert_default().push(letter),
        }
    }
    program.extend(word);
    program
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const EDITOR: &str = "# A comment\n[Desktop Entry]\nType=Application\nName=Editor\nName[de]=Texteditor\n\
        GenericName=Text Editor\nKeywords=write;notepad;\nExec=editor --new-window %U\n\
        [Desktop Action new]\nName=New\nExec=editor --new\n";

    fn english() -> Languages {
        Languages::new("en_US.UTF-8")
    }

    #[test]
    fn a_desktop_file_gives_an_app() {
        let app = parse("org.example.Editor", EDITOR, &english()).unwrap();
        assert_eq!((app.id.as_str(), app.name.as_str()), ("org.example.Editor", "Editor"));
        assert_eq!(app.words, ["Text Editor", "write", "notepad"]);
        assert_eq!(app.program, ["editor", "--new-window"]);
    }

    #[test]
    fn the_name_is_in_the_language_of_the_user() {
        for (locale, name) in [
            ("de_AT.UTF-8", "Texteditor"),
            ("fr_FR", "Editor"),
            ("C.UTF-8", "Editor"),
            ("", "Editor"),
        ] {
            let app = parse("editor", EDITOR, &Languages::new(locale)).unwrap();
            assert_eq!(app.name, name, "{locale}");
        }
    }

    #[test]
    fn some_files_are_not_for_the_launcher() {
        for (line, shown) in [
            ("NoDisplay=true", false),
            ("Hidden=true", false),
            ("OnlyShowIn=GNOME;Unity;", false),
            ("OnlyShowIn=GNOME;Jamb;", true),
            ("NotShowIn=KDE;", true),
            ("NotShowIn=jamb;", false),
            ("Type=Link", false),
            ("Exec=", false),
        ] {
            let text = EDITOR.replace("[Desktop Action", &format!("{line}\n[Desktop Action"));
            assert_eq!(parse("editor", &text, &english()).is_some(), shown, "{line}");
        }
        assert_eq!(parse("editor", "", &english()), None);
    }

    #[test]
    fn an_app_without_a_window_runs_in_the_terminal() {
        let text = EDITOR.replace("Type=", "Terminal=true\nType=");
        let app = parse("editor", &text, &english()).unwrap();
        assert_eq!(app.program, ["ptyxis", "--new-window", "--", "editor", "--new-window"]);
    }

    #[test]
    fn the_program_follows_the_quoting_rules() {
        for (exec, expected) in [
            ("app %f", vec!["app"]),
            ("app  --url=%u  --name %c 50%%", vec!["app", "--url=", "--name", "The App", "50%"]),
            (r#""/opt/my app/run" "a \"b\" \$c""#, vec!["/opt/my app/run", r#"a "b" $c"#]),
            (r#"app """#, vec!["app", ""]),
            ("", vec![]),
        ] {
            assert_eq!(program(exec, "The App"), expected, "{exec}");
        }
        assert_eq!(unescape(r"a\sb\\c\x\"), r"a b\c\x\");
    }

    #[test]
    fn the_first_folder_hides_the_same_file_in_the_next_one() {
        let (own, shared) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::write(own.path().join("a.desktop"), EDITOR.replace("Name=Editor", "Name=zebra"))
            .unwrap();
        fs::write(own.path().join("b.desktop"), "[Desktop Entry]\nHidden=true\n").unwrap();
        fs::write(shared.path().join("a.desktop"), EDITOR).unwrap();
        fs::write(shared.path().join("b.desktop"), EDITOR).unwrap();
        fs::create_dir(shared.path().join("kde")).unwrap();
        fs::write(shared.path().join("kde/c.desktop"), EDITOR).unwrap();
        fs::write(shared.path().join("d.txt"), EDITOR).unwrap();
        let apps =
            read(&[own.path().into(), shared.path().into(), "/nonexistent".into()], &english());
        let found: Vec<_> = apps.iter().map(|app| (app.id.as_str(), app.name.as_str())).collect();
        assert_eq!(found, [("kde-c", "Editor"), ("a", "zebra")]);
    }

    #[test]
    fn a_window_belongs_to_an_app_by_its_id_or_its_class() {
        let app = |id: &str, name: &str, class: &str| {
            let text =
                EDITOR.replace("Name=Editor", &format!("Name={name}\nStartupWMClass={class}"));
            parse(id, &text, &english()).unwrap()
        };
        let apps = [
            app("chrome-notes", "Notes", "Gimp"),
            app("gimp", "GIMP", "gimp-3.0"),
            app("org.example.Mail", "Mail", ""),
        ];
        for (app_id, name) in [
            ("Gimp", "GIMP"),
            ("Gimp-3.0", "GIMP"),
            ("org.example.mail", "Mail"),
            ("org.example.Other", "Other"),
            ("", ""),
        ] {
            assert_eq!(name_of(app_id, &apps), name, "{app_id}");
        }
    }

    #[test]
    fn only_installed_programs_count() {
        assert!(is_installed("/bin/sh") && is_installed("sh"));
        assert!(!is_installed("/nonexistent/app") && !is_installed("no-such-program"));
    }

    proptest! {
        #[test]
        fn no_file_stops_the_launcher(text in any::<String>(), exec in any::<String>()) {
            parse("any", &text, &english());
            parse("any", &format!("[Desktop Entry]\nType=Application\nName=A\nExec={exec}"), &english());
        }
    }
}
