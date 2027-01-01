//! Where workbooks are kept when nobody names a folder: in `alephgrid-data`, in the folder Alephgrid
//! is started in.
//!
//! On Windows, a double-click on the program starts it in the program's own folder. A package manager
//! deletes that folder, with everything in it, when it removes the program and after some updates. So
//! there, new workbooks go to the person's home folder instead. An `alephgrid-data` that is there already
//! stays in use, with a warning, so that nobody loses sight of their workbooks. One that is a link to
//! another place was made to keep them, and is used as it is. Nothing is moved or copied here.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const NAME: &str = "alephgrid-data";
/// The folder in the usual case. `--help` shows it.
const HERE: &str = "./alephgrid-data";

/// Where the workbooks are when no flag and no environment variable says so. Every command that looks for
/// them asks here, so that all of them find the same folder.
pub fn default() -> PathBuf {
    choose(Path::new("."), std::env::home_dir())
}

fn choose(here: &Path, home: Option<PathBuf>) -> PathBuf {
    if owner(here).is_some() && nothing_at(&here.join(NAME)) {
        if let Some(home) = safe(home) {
            return home.join(NAME);
        }
    }
    PathBuf::from(HERE)
}

/// What the person is told about the folder in use, under the line that names it. `named`: they named it
/// themselves. Ask when the folder is there, so that its links can be followed.
pub fn note(dir: &Path, named: bool) -> Option<String> {
    tell(Path::new("."), dir, named, std::env::home_dir())
}

fn tell(here: &Path, dir: &Path, named: bool, home: Option<PathBuf>) -> Option<String> {
    let used = here.join(dir);
    if let Some(owner) = owner(&used) {
        let used = std::path::absolute(&used).unwrap_or(used);
        let link = if used.is_symlink() { "the folder behind the link " } else { "" };
        let home = safe(home);
        let at_home = home.as_ref().map(|home| home.join(NAME)).filter(|data| !nothing_at(data));
        // In the home folder the next start finds it without a flag. But two such folders must not become
        // one, and moving a link moves no workbooks.
        let what_to_do = match home.filter(|_| !named && link.is_empty() && at_home.is_none()) {
            Some(home) => format!("Stop Alephgrid and move {} to your home folder, {}.", used.display(), home.display()),
            None => format!("Stop Alephgrid, move {link}{} to another folder, and name its new place with --data-dir.", used.display()),
        };
        // Whoever has two should know of both. If one is a link to the other, there is only one.
        let second = at_home.filter(|data| used.ends_with(NAME) && data.canonicalize().ok() != used.canonicalize().ok());
        let second = second.map(|data| format!(" Your home folder has an alephgrid-data too: {}.", data.display())).unwrap_or_default();
        return Some(format!("Your workbooks are in a folder that {owner} can delete when it updates or removes Alephgrid. {what_to_do}{second}"));
    }
    if named || dir == Path::new(HERE) {
        return None;
    }
    let owner = owner(here)?;
    Some(format!("The folder you started Alephgrid in belongs to {owner}, which can delete it with the program. So your workbooks are kept in {}.", dir.display()))
}

/// The package manager whose folder holds `place`, with links followed. In the folder of one there can be
/// the folder of another: the nearest one put the program there.
fn owner(place: &Path) -> Option<&'static str> {
    // What is not there, and some drives, have no real path to give: then what is written counts.
    let real = place.canonicalize().or_else(|_| std::path::absolute(place)).ok()?;
    real.ancestors().find_map(manager)
}

/// The package manager that keeps its programs, or this one, in `folder` itself.
fn manager(folder: &Path) -> Option<&'static str> {
    let mut names = folder.ancestors().map(|f| f.file_name().unwrap_or_default().to_string_lossy().to_lowercase());
    let mut next = || names.next().unwrap_or_default();
    let (name, parent) = (next(), next());
    match (parent.as_str(), name.as_str()) {
        ("scoop", "apps") => Some("Scoop"),
        ("winget", "packages" | "links") => Some("winget"),
        ("cellar", "alephgrid") => Some("Homebrew"),
        (_, "node_modules") => Some("npm"),
        (_, "site-packages") => Some("your Python package manager"),
        // The wheel puts the program into the `bin` of an environment, on Windows into its `Scripts`. uv and
        // pipx make one for each program, and delete it with the program.
        (_, "bin" | "scripts") if folder.with_file_name("pyvenv.cfg").is_file() => Some("your Python package manager"),
        // Scoop and winget can be set to use any folder. Scoop still has ROOT/apps/alephgrid/VERSION and
        // ROOT/shims, and winget still names a folder after the package.
        ("apps", "alephgrid") if folder.ancestors().nth(2).is_some_and(|root| root.join("shims").is_dir()) => Some("Scoop"),
        _ if name == "alephgrid.alephgrid" || name.starts_with("alephgrid.alephgrid_") => Some("winget"),
        _ => None,
    }
}

/// The home folder, if there is one and no package manager deletes it.
fn safe(home: Option<PathBuf>) -> Option<PathBuf> {
    home.filter(|home| home.is_dir() && owner(home).is_none())
}

/// Nothing has this name, not even a link whose target is gone: the drive behind it can come back.
fn nothing_at(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Folders that package managers keep a program in, and who they belong to.
    const OWNED: [(&str, &str); 11] = [
        ("scoop/apps/alephgrid/0.7.1", "Scoop"),
        ("ProgramData/scoop/apps/alephgrid/current", "Scoop"),
        ("AppData/Local/Microsoft/WinGet/Packages/Alephgrid.Alephgrid_Microsoft.Winget.Source_8wekyb3d8bbwe", "winget"),
        ("AppData/Local/Microsoft/WinGet/Links", "winget"),
        ("Program Files/WinGet/Packages/Alephgrid.Alephgrid__DefaultSource", "winget"),
        ("opt/homebrew/Cellar/alephgrid/0.7.1/bin", "Homebrew"),
        ("home/linuxbrew/.linuxbrew/Cellar/alephgrid/0.7.1", "Homebrew"),
        ("lib/node_modules/@alephgridhq/win32-x64/bin", "npm"),
        (".npm/_npx/1a2b3c/node_modules/alephgrid", "npm"),
        ("venv/lib/python3.13/site-packages/alephgrid/bin", "your Python package manager"),
        ("venv/Lib/site-packages", "your Python package manager"),
    ];

    /// `path` under `root`, with the strokes of this system.
    fn at(root: &Path, path: &str) -> PathBuf {
        root.join(path).components().collect()
    }

    /// The same, made, with every folder above it.
    fn made(root: &Path, path: &str) -> PathBuf {
        let dir = at(root, path);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A link to the folder `to`. On Windows a junction, which needs no rights.
    fn link(to: &Path, at: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, at).unwrap();
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(at).arg(to).output().unwrap();
            assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        }
    }

    #[test]
    fn the_folders_of_every_package_manager_are_known() {
        let dir = tempfile::tempdir().unwrap();
        for (path, who) in OWNED {
            assert_eq!(owner(&made(dir.path(), path)), Some(who), "{path}");
            // Each spelling in a folder of its own: most drives of macOS and Windows take both for one.
            for (spelling, other) in [("small", path.to_lowercase()), ("capitals", path.to_uppercase())] {
                assert_eq!(owner(&made(&dir.path().join(spelling), &other)), Some(who), "{other}");
            }
            // Not there yet, so there is no real path to ask for: what is written decides.
            assert_eq!(owner(&at(&dir.path().join("later"), path)), Some(who), "{path}, not made");
        }
    }

    /// Scoop and winget can be set to keep programs in any folder, such as D:\tools. Scoop always has
    /// `shims` beside `apps`, and winget names the folder after the package.
    #[test]
    fn scoop_and_winget_are_known_in_any_folder() {
        for (path, who) in [
            ("apps/alephgrid", "Scoop"),
            ("apps/alephgrid/0.7.1", "Scoop"),
            ("apps/alephgrid/current", "Scoop"),
            ("apps/alephgrid/0.7.1/alephgrid-data", "Scoop"),
            ("Alephgrid.Alephgrid_Microsoft.Winget.Source_8wekyb3d8bbwe", "winget"),
            ("Alephgrid.Alephgrid/bin", "winget"),
        ] {
            for path in [path.to_string(), path.to_lowercase(), path.to_uppercase()] {
                let tools = tempfile::tempdir().unwrap();
                made(tools.path(), "shims");
                assert_eq!(owner(&made(tools.path(), &path)), Some(who), "{path}");
            }
        }
    }

    /// The wheel puts the program into the `bin` of a Python environment, on Windows into its `Scripts`. uv
    /// and pipx make an environment for each program, and delete it with the program.
    #[test]
    fn the_programs_of_a_python_environment_are_known_anywhere() {
        for path in [
            "uv/tools/alephgrid/bin",
            "uv/tools/alephgrid/Scripts",
            "pipx/venvs/alephgrid/bin",
            "pipx/venvs/alephgrid/Scripts",
            "project/.venv/bin",
            "project/.venv/Scripts",
        ] {
            for path in [path.to_string(), path.to_lowercase(), path.to_uppercase()] {
                let dir = tempfile::tempdir().unwrap();
                let programs = made(dir.path(), &path);
                let data = made(&programs, "alephgrid-data");
                assert_eq!(owner(&data), None, "{path}, not in an environment");
                std::fs::write(programs.with_file_name("pyvenv.cfg"), "").unwrap();
                for place in [programs, data] {
                    assert_eq!(owner(&place), Some("your Python package manager"), "{}", place.display());
                }
            }
        }
    }

    /// uv and pipx link the program into `~/.local/bin`, and delete only the link there. No package manager
    /// deletes the folder around an environment, or a folder of notes that somebody made into one.
    #[test]
    fn around_its_programs_a_python_environment_belongs_to_nobody() {
        let home = tempfile::tempdir().unwrap();
        for environment in ["uv/tools/alephgrid", "pipx/venvs/alephgrid", "project/.venv", "notes"] {
            std::fs::write(made(home.path(), environment).join("pyvenv.cfg"), "").unwrap();
        }
        for path in [".local/bin", "uv/tools", "pipx/venvs", "project", "project/bin", "project/scripts/alephgrid-data", "notes", "notes/2026/bin"] {
            assert_eq!(owner(&made(home.path(), path)), None, "{path}");
        }
    }

    /// Many people have a folder called `apps`.
    #[test]
    fn without_shims_beside_it_a_folder_called_apps_belongs_to_nobody() {
        let home = tempfile::tempdir().unwrap();
        let mine = ["apps/mine/2026", "apps/alephgrid/0.7.1", "apps/alephgrid/current/alephgrid-data"].map(|path| made(home.path(), path));
        let nobodys = |when: &str| {
            for place in &mine {
                assert_eq!(owner(place), None, "{when}: {}", place.display());
            }
        };
        nobodys("no shims");
        made(home.path(), "apps/shims");
        made(home.path(), "apps/mine/shims");
        nobodys("shims elsewhere");
        std::fs::write(home.path().join("shims"), "").unwrap();
        nobodys("a file called shims");
    }

    /// Windows parts folders with both strokes, and gives real paths in a form of their own.
    #[cfg(windows)]
    #[test]
    fn both_strokes_part_folders_on_windows() {
        let dir = tempfile::tempdir().unwrap();
        for (path, who) in OWNED {
            made(dir.path(), path);
            for written in [path.to_string(), path.replace('/', "\\")] {
                let place = dir.path().join(&written);
                assert_eq!(owner(&place), Some(who), "{}", place.display());
                let real = place.canonicalize().unwrap();
                assert!(real.to_string_lossy().starts_with(r"\\?\"), "{}", real.display());
                assert_eq!(owner(&real), Some(who), "{}", real.display());
            }
        }
        for written in [r"C:\Users\ann\scoop\apps\alephgrid\current", "C:/Users/ann/scoop/apps/alephgrid/current"] {
            assert_eq!(owner(Path::new(written)), Some("Scoop"), "{written}");
        }
    }

    /// Elsewhere a backslash is a letter like any other.
    #[cfg(unix)]
    #[test]
    fn a_backslash_parts_no_folders_on_unix() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(owner(&made(dir.path(), r"scoop\apps\alephgrid\0.7.1")), None);
    }

    #[test]
    fn other_folders_belong_to_nobody() {
        let dir = tempfile::tempdir().unwrap();
        for path in [
            "",
            "Documents/budget",
            "scoop",
            "scoop/persist/alephgrid/alephgrid-data",
            "scoop/shims",
            "apps/alephgrid",
            "scoop/old/apps",
            "my-scoop/apps/alephgrid",
            "scoop/apps2/alephgrid",
            "WinGet/State",
            "Packages/alephgrid",
            "opt/homebrew/bin",
            "Cellars/alephgrid",
            "wine-cellar",
            "Documents/Cellar/2026",
            "node_modules.old/alephgrid",
            "my-site-packages",
            "Alephgrid.AlephgridNotes",
            "my Alephgrid.Alephgrid_notes",
            // Beside `shims`, but not a version of a program in `apps`.
            "tools/shims",
            "tools/persist/alephgrid/alephgrid-data",
            "tools/my-apps/alephgrid/0.7.1",
            // A repository can have `apps` and `shims` too.
            "tools/apps/web/src",
            "tools/apps/alephgrid-notes/2026/alephgrid-data",
            // A zip that somebody unpacked.
            "Downloads/alephgrid-0.7.1-x86_64-pc-windows-msvc",
        ] {
            assert_eq!(owner(&made(dir.path(), path)), None, "{path}");
        }
    }

    /// A package manager can itself be in the folder of another. The nearest one put the program there.
    #[test]
    fn the_nearest_package_manager_is_named() {
        let dir = tempfile::tempdir().unwrap();
        made(dir.path(), "tools/shims");
        for (path, who) in [
            ("scoop/apps/nodejs/22.1.0/node_modules/alephgrid", "npm"),
            ("tools/apps/nodejs/22.1.0/node_modules/alephgrid", "npm"),
            ("opt/homebrew/Cellar/python@3.13/3.13.1/lib/python3.13/site-packages/alephgrid", "your Python package manager"),
            ("lib/node_modules/scoop/apps/alephgrid", "Scoop"),
        ] {
            assert_eq!(owner(&made(dir.path(), path)), Some(who), "{path}");
        }
    }

    #[test]
    fn links_are_followed() {
        let dir = tempfile::tempdir().unwrap();
        let version = made(dir.path(), "scoop/apps/alephgrid/0.7.1");
        // Scoop's own link to the version in use, and one that somebody put on their desktop.
        let current = at(dir.path(), "scoop/apps/alephgrid/current");
        let desktop = made(dir.path(), "Desktop").join("grid");
        for way in [&current, &desktop] {
            link(&version, way);
            assert_eq!(owner(way), Some("Scoop"), "{}", way.display());
        }
        link(&made(dir.path(), "scoop/persist/alephgrid/alephgrid-data"), &version.join("alephgrid-data"));
        for way in [&version, &current, &desktop] {
            assert_eq!(owner(&way.join("alephgrid-data")), None, "{}: the workbooks are not in the folder that goes away", way.display());
        }
    }

    /// Nothing there yet: new workbooks go to the home folder, whichever package manager it is.
    #[test]
    fn new_workbooks_go_to_the_home_folder() {
        let dir = tempfile::tempdir().unwrap();
        let home = made(dir.path(), "home/ann");
        let data = home.join("alephgrid-data");
        for (path, who) in OWNED {
            let here = made(dir.path(), path);
            assert_eq!(choose(&here, Some(home.clone())), data, "{path}");
            assert_eq!(
                tell(&here, &data, false, Some(home.clone())).unwrap(),
                format!("The folder you started Alephgrid in belongs to {who}, which can delete it with the program. So your workbooks are kept in {}.", data.display())
            );
        }
        assert!(!data.exists(), "choosing makes nothing");
    }

    /// Workbooks that are there stay in use, and the person is told what to do.
    #[test]
    fn workbooks_that_are_there_are_used_with_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        let home = made(dir.path(), "home/ann");
        for (path, who) in OWNED {
            let here = made(dir.path(), path);
            let there = made(&here, "alephgrid-data");
            assert_eq!(choose(&here, Some(home.clone())), Path::new(HERE), "{path}");
            assert_eq!(
                tell(&here, Path::new(HERE), false, Some(home.clone())).unwrap(),
                format!(
                    "Your workbooks are in a folder that {who} can delete when it updates or removes Alephgrid. Stop Alephgrid and move {} to your home folder, {}.",
                    there.display(),
                    home.display()
                )
            );
        }
    }

    /// The home folder can hold workbooks already. Two such folders moved into one would lose some, so the
    /// person hears of both.
    #[test]
    fn the_warning_never_sends_workbooks_into_a_folder_that_holds_others() {
        let dir = tempfile::tempdir().unwrap();
        let here = made(dir.path(), "scoop/apps/alephgrid/0.7.0");
        let there = made(&here, "alephgrid-data");
        let home = made(dir.path(), "home/ann");
        let other = made(&home, "alephgrid-data");
        assert_eq!(choose(&here, Some(home.clone())), Path::new(HERE));
        for (folder, named) in [(Path::new(HERE), false), (there.as_path(), true)] {
            assert_eq!(
                tell(&here, folder, named, Some(home.clone())).unwrap(),
                format!(
                    "Your workbooks are in a folder that Scoop can delete when it updates or removes Alephgrid. Stop Alephgrid, move {} to another folder, and name its new place with --data-dir. Your home folder has an alephgrid-data too: {}.",
                    there.display(),
                    other.display()
                )
            );
        }
    }

    /// The `alephgrid-data` in the home folder can be a link to the one in use. Nobody should look for a
    /// second one then.
    #[test]
    fn a_link_in_the_home_folder_makes_no_second_folder() {
        let dir = tempfile::tempdir().unwrap();
        let here = made(dir.path(), "scoop/apps/alephgrid/0.7.1");
        let home = made(dir.path(), "home/ann");
        link(&made(&here, "alephgrid-data"), &home.join("alephgrid-data"));
        for from in [&here, &home] {
            let told = tell(from, Path::new(HERE), false, Some(home.clone())).expect("a warning");
            assert!(told.ends_with(" to another folder, and name its new place with --data-dir."), "{told}");
        }
    }

    /// Somebody made the link to keep their workbooks. There can be nothing in the folder behind it yet.
    #[test]
    fn a_link_to_a_safe_place_is_used_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let home = made(dir.path(), "home/ann");
        let here = made(dir.path(), "scoop/apps/alephgrid/0.7.1");
        link(&made(dir.path(), "scoop/persist/alephgrid/alephgrid-data"), &here.join("alephgrid-data"));
        assert_eq!(choose(&here, Some(home.clone())), Path::new(HERE));
        assert_eq!(tell(&here, Path::new(HERE), false, Some(home)), None);
    }

    /// A link into the folder of a package manager saves nothing. Nor does it save the workbooks to move
    /// the link, so the warning speaks of the folder behind it.
    #[test]
    fn a_link_to_an_owned_place_gets_the_warning() {
        let dir = tempfile::tempdir().unwrap();
        let home = made(dir.path(), "home/ann");
        let old = made(dir.path(), "scoop/apps/alephgrid/0.7.0/alephgrid-data");
        for here in [made(dir.path(), "scoop/apps/alephgrid/0.7.1"), made(dir.path(), "Documents")] {
            let way = here.join("alephgrid-data");
            link(&old, &way);
            assert_eq!(choose(&here, Some(home.clone())), Path::new(HERE));
            assert_eq!(
                tell(&here, Path::new(HERE), false, Some(home.clone())).unwrap(),
                format!(
                    "Your workbooks are in a folder that Scoop can delete when it updates or removes Alephgrid. Stop Alephgrid, move the folder behind the link {} to another folder, and name its new place with --data-dir.",
                    way.display()
                )
            );
        }
    }

    /// The drive behind a link can be unplugged. Other workbooks in its place would look like a loss.
    #[test]
    fn a_link_to_nothing_is_not_replaced_by_the_home_folder() {
        let dir = tempfile::tempdir().unwrap();
        let home = made(dir.path(), "home/ann");
        let here = made(dir.path(), "scoop/apps/alephgrid/0.7.1");
        let drive = made(dir.path(), "drive/workbooks");
        link(&drive, &here.join("alephgrid-data"));
        std::fs::remove_dir(&drive).unwrap();
        assert!(!here.join("alephgrid-data").exists());
        assert_eq!(choose(&here, Some(home)), Path::new(HERE));
    }

    /// As before, with the warning: a place that may go away is better than none.
    #[test]
    fn without_a_safe_home_folder_it_stays_where_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let here = made(dir.path(), "scoop/apps/alephgrid/0.7.1");
        for home in [None, Some(PathBuf::new()), Some(dir.path().join("not-made")), Some(made(dir.path(), "scoop/apps/ann"))] {
            assert_eq!(choose(&here, home.clone()), Path::new(HERE), "{home:?}");
            // The server has made the folder by the time it says where it is.
            let there = made(&here, "alephgrid-data");
            let told = tell(&here, Path::new(HERE), false, home.clone()).expect("a warning");
            assert!(told.contains("a folder that Scoop can delete") && told.contains("with --data-dir"), "{home:?}: {told}");
            std::fs::remove_dir(there).unwrap();
        }
    }

    #[test]
    fn in_every_other_folder_nothing_changes() {
        let dir = tempfile::tempdir().unwrap();
        let home = made(dir.path(), "home/ann");
        made(&home, "alephgrid-data");
        for path in ["Documents", "Downloads/alephgrid-0.7.1-x86_64-pc-windows-msvc", "scoop/persist/alephgrid", "home/ann"] {
            let here = made(dir.path(), path);
            assert_eq!(choose(&here, Some(home.clone())), Path::new(HERE), "{path}");
            assert_eq!(tell(&here, Path::new(HERE), false, Some(home.clone())), None, "{path}");
        }
        // The tests themselves run in an ordinary folder. `--help` shows this text, so every letter counts.
        assert_eq!(default().to_str(), Some("./alephgrid-data"));
    }

    /// What a person names is used, and they hear only about a folder that can go away.
    #[test]
    fn a_named_folder_gets_the_warning_only_where_it_can_be_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let home = made(dir.path(), "home/ann");
        let here = made(dir.path(), "scoop/apps/alephgrid/0.7.1");
        for named in [made(dir.path(), "Documents/workbooks"), made(&home, "alephgrid-data")] {
            assert_eq!(tell(&here, &named, true, Some(home.clone())), None, "{}", named.display());
        }
        let owned = made(&here, "mine");
        for (from, named) in [(&here, Path::new("mine")), (&home, owned.as_path())] {
            assert_eq!(
                tell(from, named, true, Some(home.clone())).unwrap(),
                format!(
                    "Your workbooks are in a folder that Scoop can delete when it updates or removes Alephgrid. Stop Alephgrid, move {} to another folder, and name its new place with --data-dir.",
                    owned.display()
                )
            );
        }
    }

    /// All commands find the same workbooks only if each of them asks this module. `alephgrid
    /// extensions` is one that no test can start, because it downloads.
    #[test]
    fn no_command_has_a_default_of_its_own() {
        for (file, text) in [("main.rs", include_str!("main.rs")), ("governance/ledger.rs", include_str!("governance/ledger.rs"))] {
            let own: Vec<_> = text.lines().enumerate().filter(|(_, l)| l.contains("alephgrid-data")).map(|(i, l)| format!("{file}:{}: {}", i + 1, l.trim())).collect();
            assert!(own.is_empty(), "{own:#?}");
        }
    }
}
