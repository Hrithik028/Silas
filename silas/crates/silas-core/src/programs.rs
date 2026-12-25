//! Finding and running programs the user installed, such as `npx`, `codex` or `claude`.
use std::{
    env,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

/// The PATH for finding such programs and for running them, since many are `#!/usr/bin/env node`
/// scripts: the inherited PATH, then the usual install folders that exist. `None` on Windows,
/// where the inherited PATH is complete.
///
/// macOS starts apps opened from Finder with `/usr/bin:/bin:/usr/sbin:/sbin`, and Linux desktop
/// launchers do not read the shell's profile either.
pub fn search_path() -> Option<OsString> {
    if cfg!(windows) {
        return None;
    }
    let home = env::var_os("HOME").map(PathBuf::from);
    Some(extend_path(env::var_os("PATH").as_deref(), install_folders(home.as_deref())))
}

/// The usual macOS and Linux install folders, best first, whether or not they exist.
pub fn install_folders(home: Option<&Path>) -> Vec<PathBuf> {
    let in_home = |folders: &[&str]| -> Vec<PathBuf> { home.iter().flat_map(|home| folders.iter().map(|folder| home.join(folder))).collect() };
    let mut folders = in_home(&[".local/bin", ".claude/local", ".npm-global/bin", ".bun/bin", ".volta/bin"]);
    folders.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    folders.extend(in_home(&[
        ".asdf/shims",
        ".local/share/mise/shims",
        ".cargo/bin",
        ".local/share/fnm/aliases/default/bin",
        "Library/Application Support/fnm/aliases/default/bin",
        ".fnm/aliases/default/bin",
    ]));
    folders.extend(home.and_then(|home| newest_nvm_bin(&home.join(".nvm/versions/node"))));
    folders.extend(["/usr/bin", "/bin"].map(PathBuf::from));
    folders
}

/// The first executable file called `name` in the folders of `path`.
#[cfg(unix)]
pub fn find(name: &str, path: &OsStr) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    if name.is_empty() || name.contains('/') {
        return None;
    }
    env::split_paths(path)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(name))
        .find(|file| file.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

fn extend_path(inherited: Option<&OsStr>, folders: Vec<PathBuf>) -> OsString {
    let mut path: Vec<PathBuf> = inherited.filter(|path| !path.is_empty()).map(|path| env::split_paths(path).collect()).unwrap_or_default();
    for folder in folders {
        if folder.is_dir() && !path.contains(&folder) && env::join_paths([&folder]).is_ok() {
            path.push(folder);
        }
    }
    env::join_paths(path).unwrap_or_else(|_| inherited.unwrap_or_default().to_owned())
}

fn newest_nvm_bin(versions: &Path) -> Option<PathBuf> {
    let installed = versions.read_dir().ok()?.flatten().filter_map(|entry| {
        let version = node_version(entry.file_name().to_str()?)?;
        let bin = entry.path().join("bin");
        bin.join("node").is_file().then_some((version, bin))
    });
    installed.max().map(|(_, bin)| bin)
}

fn node_version(name: &str) -> Option<[u32; 3]> {
    let parts: Vec<u32> = name.strip_prefix('v')?.split('.').map(|part| part.parse().ok()).collect::<Option<_>>()?;
    parts.try_into().ok()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, process::Command};

    fn write_script(file: &Path, text: &str) {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn inherited_folders_come_first_and_only_existing_new_ones_follow() {
        let root = tempfile::tempdir().unwrap();
        let [own, shared, extra, missing] = ["own", "shared", "extra", "missing"].map(|name| root.path().join(name));
        for folder in [&own, &shared, &extra] {
            fs::create_dir(folder).unwrap();
        }
        let inherited = env::join_paths([&own, &shared]).unwrap();
        let path = extend_path(Some(&inherited), vec![shared.clone(), missing, extra.clone(), extra.clone()]);
        assert_eq!(env::split_paths(&path).collect::<Vec<_>>(), [own, shared, extra.clone()]);
        for nothing in [None, Some(OsStr::new(""))] {
            assert_eq!(extend_path(nothing, vec![extra.clone()]), extra);
        }
    }

    #[test]
    fn newest_complete_nvm_version_wins_by_number() {
        let home = tempfile::tempdir().unwrap();
        let versions = home.path().join(".nvm/versions/node");
        for version in ["v9.11.2", "v22.9.0", "v22.10.0", "system"] {
            write_script(&versions.join(version).join("bin/node"), "");
        }
        fs::create_dir_all(versions.join("v24.0.0")).unwrap();
        let folders = install_folders(Some(home.path()));
        let nvm: Vec<_> = folders.iter().filter(|folder| folder.starts_with(&versions)).collect();
        assert_eq!(nvm, [&versions.join("v22.10.0/bin")]);
    }

    #[test]
    fn env_script_in_an_install_folder_finds_its_interpreter() {
        let home = tempfile::tempdir().unwrap();
        write_script(&home.path().join(".nvm/versions/node/v22.10.0/bin/node"), "");
        write_script(&home.path().join(".nvm/versions/node/v22.10.0/bin/silas-test-runtime"), "#!/bin/sh\necho \"ran $(basename \"$1\")\"\n");
        write_script(&home.path().join(".npm-global/bin/silas-test-cli"), "#!/usr/bin/env silas-test-runtime\n");
        let finder = OsStr::new("/usr/bin:/bin:/usr/sbin:/sbin");
        assert_eq!(find("silas-test-cli", finder), None);

        let path = extend_path(Some(finder), install_folders(Some(home.path())));
        let cli = find("silas-test-cli", &path).unwrap();
        assert!(!Command::new(&cli).env("PATH", finder).output().unwrap().status.success());
        let output = Command::new(&cli).env("PATH", &path).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout), "ran silas-test-cli\n");
    }

    #[test]
    fn find_skips_files_that_cannot_run() {
        let root = tempfile::tempdir().unwrap();
        let [plain, runnable] = ["plain/tool", "runnable/tool"].map(|name| root.path().join(name));
        write_script(&plain, "");
        fs::set_permissions(&plain, fs::Permissions::from_mode(0o644)).unwrap();
        write_script(&runnable, "");
        let path = env::join_paths([plain.parent().unwrap(), runnable.parent().unwrap()]).unwrap();
        assert_eq!(find("tool", &path), Some(runnable));
        assert_eq!(find("plain/tool", root.path().as_os_str()), None);
    }
}
