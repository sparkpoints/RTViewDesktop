use crate::lang::Lang;
use std::{
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn settings_path(home: Option<OsString>) -> io::Result<PathBuf> {
    home.filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .map(|home| home.join("Library/Application Support/RTView-Hybrid/settings.conf"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "settings home unavailable"))
}

pub fn load() -> Lang {
    settings_path(std::env::var_os("HOME"))
        .map(|path| load_from(&path))
        .unwrap_or_default()
}

pub fn save(lang: Lang) -> io::Result<()> {
    save_to(&settings_path(std::env::var_os("HOME"))?, lang)
}

fn regular_file_or_missing(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "settings must be a regular file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn load_from(path: &Path) -> Lang {
    if !matches!(regular_file_or_missing(path), Ok(true)) {
        return Lang::default();
    }
    let Ok(contents) = fs::read_to_string(path) else {
        return Lang::default();
    };
    contents
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(key, _)| key.trim() == "lang")
        .last()
        .and_then(|(_, value)| Lang::from_code(value.trim()))
        .unwrap_or_default()
}

pub fn save_to(path: &Path, lang: Lang) -> io::Result<()> {
    // Error messages are deliberately path-free: callers may display them in diagnostics.
    save_to_inner(path, lang)
        .map_err(|error| io::Error::new(error.kind(), "could not save language settings"))
}

fn save_to_inner(path: &Path, lang: Lang) -> io::Result<()> {
    let contents = if regular_file_or_missing(path)? {
        fs::read_to_string(path)?
    } else {
        String::new()
    };
    let mut updated = String::new();
    let mut replaced = false;
    for line in contents.split_inclusive('\n') {
        if line
            .split_once('=')
            .is_some_and(|(key, _)| key.trim() == "lang")
        {
            // Replace duplicate language keys as well, retaining every unrelated line verbatim.
            updated.push_str(&format!("lang={}\n", lang.code()));
            replaced = true;
        } else {
            updated.push_str(line);
        }
    }
    if !replaced {
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str(&format!("lang={}\n", lang.code()));
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let (temporary, mut file) = loop {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(
            ".rtview-settings-{}-{sequence}.tmp",
            std::process::id()
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => break (temporary, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let result = (|| {
        file.write_all(updated.as_bytes())?;
        file.sync_all()?;
        drop(file);
        regular_file_or_missing(path)?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDirectory(PathBuf);

    impl TempDirectory {
        fn new() -> Self {
            loop {
                let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
                let path = std::env::temp_dir().join(format!(
                    "rtview-settings-test-{}-{sequence}",
                    std::process::id()
                ));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("cannot create isolated settings directory: {error}"),
                }
            }
        }

        fn config(&self) -> PathBuf {
            self.0.join("settings.conf")
        }
    }

    impl Drop for TempDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn missing_and_invalid_settings_default_to_chinese() {
        let directory = TempDirectory::new();
        let path = directory.config();
        assert_eq!(load_from(&path), Lang::Cn);
        for contents in ["", "unrelated=true\n", "lang=invalid\n", "lang=\n"] {
            fs::write(&path, contents).unwrap();
            assert_eq!(load_from(&path), Lang::Cn);
        }
        fs::write(&path, [0xff]).unwrap();
        assert_eq!(load_from(&path), Lang::Cn);
    }

    #[test]
    fn valid_settings_load_and_round_trip() {
        let directory = TempDirectory::new();
        let path = directory.config();
        fs::write(&path, " lang = en \n").unwrap();
        assert_eq!(load_from(&path), Lang::En);
        save_to(&path, Lang::Cn).unwrap();
        assert_eq!(load_from(&path), Lang::Cn);
        let nested = directory.0.join("new/settings.conf");
        save_to(&nested, Lang::En).unwrap();
        assert_eq!(load_from(&nested), Lang::En);
    }

    #[test]
    fn saving_preserves_unknown_settings_and_comments() {
        let directory = TempDirectory::new();
        let path = directory.config();
        fs::write(&path, "# preferences\nfuture = keep\nlang=cn\nother=value").unwrap();
        save_to(&path, Lang::En).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "# preferences\nfuture = keep\nlang=en\nother=value"
        );
        fs::write(&path, "future=keep").unwrap();
        save_to(&path, Lang::En).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "future=keep\nlang=en\n");
    }

    #[test]
    fn save_failure_is_path_free_and_non_files_are_rejected() {
        let directory = TempDirectory::new();
        let path = directory.config();
        fs::create_dir(&path).unwrap();
        assert_eq!(load_from(&path), Lang::Cn);
        let error = save_to(&path, Lang::En).unwrap_err();
        assert_eq!(error.to_string(), "could not save language settings");
        assert!(path.is_dir());
        let blocked = directory.0.join("blocked");
        fs::write(&blocked, "not a directory").unwrap();
        assert!(save_to(&blocked.join("settings.conf"), Lang::En).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_settings_are_not_read_or_overwritten() {
        let directory = TempDirectory::new();
        let target = directory.0.join("target");
        fs::write(&target, "lang=en\n").unwrap();
        let path = directory.config();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert_eq!(load_from(&path), Lang::Cn);
        assert!(save_to(&path, Lang::Cn).is_err());
        assert!(
            fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "lang=en\n");
    }

    #[test]
    fn missing_home_never_falls_back_to_working_directory() {
        // Inject HOME instead of mutating process environment or touching real preferences.
        assert!(settings_path(None).is_err());
        assert!(settings_path(Some(OsString::new())).is_err());
        assert!(settings_path(Some(OsString::from("relative"))).is_err());
        let directory = TempDirectory::new();
        assert_eq!(
            settings_path(Some(directory.0.clone().into_os_string())).unwrap(),
            directory
                .0
                .join("Library/Application Support/RTView-Hybrid/settings.conf")
        );
    }
}
