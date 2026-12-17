//! 用户偏好持久化：语言、右侧模块面板开关/展开状态与工作区偏好，共用 settings.conf 键值行。
use crate::lang::Lang;
use crate::modules::{Module, ModulePrefs};
use crate::workspace::{AnalysisMode, DoseImageMode, DoseOrientation, ViewerLayout, WorkspaceTab};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 侧栏/检查器宽度的默认值与合法范围；越界的落盘值会被钳制。
pub const SIDEBAR_WIDTH_DEFAULT: f32 = 280.;
pub const INSPECTOR_WIDTH_DEFAULT: f32 = 260.;
pub const PANEL_WIDTH_MIN: f32 = 200.;
pub const PANEL_WIDTH_MAX: f32 = 600.;

/// 工作区呈现偏好：面板开关/宽度、各标签页布局与剂量/DVH 显示选项。
/// 只存可重启恢复的稳态选项；最大化、紧凑面板等瞬时状态不落盘。
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspacePrefs {
    pub sidebar_width: f32,
    pub inspector_width: f32,
    pub sidebar_open: bool,
    pub inspector_open: bool,
    pub layouts: [ViewerLayout; 4],
    pub dose_orientation: DoseOrientation,
    pub dose_image_mode: DoseImageMode,
    pub analysis_mode: AnalysisMode,
    pub dvh_sort: String,
}

impl Default for WorkspacePrefs {
    fn default() -> Self {
        Self {
            sidebar_width: SIDEBAR_WIDTH_DEFAULT,
            inspector_width: INSPECTOR_WIDTH_DEFAULT,
            sidebar_open: true,
            inspector_open: false,
            layouts: WorkspaceTab::ALL.map(|(tab, _, _)| tab.default_layout()),
            dose_orientation: DoseOrientation::Vertical,
            dose_image_mode: DoseImageMode::Axial,
            analysis_mode: AnalysisMode::SideBySide,
            dvh_sort: "original".to_string(),
        }
    }
}

/// 一次读到的完整用户偏好。
#[derive(Clone, Debug, PartialEq)]
pub struct Preferences {
    pub lang: Lang,
    pub modules: ModulePrefs,
    pub workspace: WorkspacePrefs,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            lang: Lang::default(),
            modules: ModulePrefs::default(),
            workspace: WorkspacePrefs::default(),
        }
    }
}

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

pub fn load_all() -> Preferences {
    settings_path(std::env::var_os("HOME"))
        .map(|path| load_all_from(&path))
        .unwrap_or_default()
}

pub fn save_all(prefs: &Preferences) -> io::Result<()> {
    save_all_to(&settings_path(std::env::var_os("HOME"))?, prefs)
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

/// 解析键值行；重复键取最后出现的值，注释与未知行忽略。
fn parse_key_values(contents: &str) -> HashMap<String, String> {
    let mut values = HashMap::new();
    for line in contents.lines() {
        if let Some((key, value)) = line.split_once('=') {
            values.insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    values
}

pub fn load_from(path: &Path) -> Lang {
    load_all_from(path).lang
}

pub fn load_all_from(path: &Path) -> Preferences {
    if !matches!(regular_file_or_missing(path), Ok(true)) {
        return Preferences::default();
    }
    let Ok(contents) = fs::read_to_string(path) else {
        return Preferences::default();
    };
    let values = parse_key_values(&contents);
    let lang = values
        .get("lang")
        .and_then(|value| Lang::from_code(value.as_str()))
        .unwrap_or_default();

    // 缺失的 module_<key> 按默认开启处理，避免半截文件把模块全部关掉。
    let mut enabled = BTreeSet::new();
    for module in Module::ALL {
        let key = format!("module_{}", module.key());
        let on = values.get(&key).is_none_or(|value| value == "on");
        if on {
            enabled.insert(module);
        }
    }
    let mut open = BTreeSet::new();
    match values.get("modules_open") {
        Some(raw) => {
            for key in raw.split(',') {
                if let Some(module) = Module::from_key(key.trim()) {
                    if enabled.contains(&module) {
                        open.insert(module);
                    }
                }
            }
        }
        None => open = enabled.clone(),
    }
    // 宽度缺失或非法时取默认，越界钳制；其余枚举键无法识别时同样回退默认。
    let width = |key: &str, default: f32| {
        values
            .get(key)
            .and_then(|value| value.parse::<f32>().ok())
            .filter(|value| value.is_finite())
            .map(|value| value.clamp(PANEL_WIDTH_MIN, PANEL_WIDTH_MAX))
            .unwrap_or(default)
    };
    let flag = |key: &str, default: bool| {
        values
            .get(key)
            .map(|value| value == "true")
            .unwrap_or(default)
    };
    let workspace = WorkspacePrefs {
        sidebar_width: width("sidebar_width", SIDEBAR_WIDTH_DEFAULT),
        inspector_width: width("inspector_width", INSPECTOR_WIDTH_DEFAULT),
        sidebar_open: flag("sidebar_open", true),
        inspector_open: flag("inspector_open", false),
        layouts: WorkspaceTab::ALL.map(|(tab, _, _)| {
            values
                .get(&format!("layout_{}", tab.key()))
                .and_then(|value| ViewerLayout::from_key(value))
                .unwrap_or_else(|| tab.default_layout())
        }),
        dose_orientation: values
            .get("dose_orientation")
            .and_then(|value| DoseOrientation::from_key(value))
            .unwrap_or(DoseOrientation::Vertical),
        dose_image_mode: values
            .get("dose_image_mode")
            .and_then(|value| DoseImageMode::from_key(value))
            .unwrap_or(DoseImageMode::Axial),
        analysis_mode: values
            .get("analysis_mode")
            .and_then(|value| AnalysisMode::from_key(value))
            .unwrap_or(AnalysisMode::SideBySide),
        dvh_sort: values
            .get("dvh_sort")
            .cloned()
            .unwrap_or_else(|| "original".to_string()),
    };
    Preferences {
        lang,
        modules: ModulePrefs { enabled, open },
        workspace,
    }
}

pub fn save_to(path: &Path, lang: Lang) -> io::Result<()> {
    // Error messages are deliberately path-free: callers may display them in diagnostics.
    save_to_inner(path, lang)
        .map_err(|error| io::Error::new(error.kind(), "could not save language settings"))
}

pub fn save_all_to(path: &Path, prefs: &Preferences) -> io::Result<()> {
    save_all_to_inner(path, prefs)
        .map_err(|error| io::Error::new(error.kind(), "could not save settings"))
}

fn save_to_inner(path: &Path, lang: Lang) -> io::Result<()> {
    write_replaced(path, &[("lang".to_string(), lang.code().to_string())])
}

fn save_all_to_inner(path: &Path, prefs: &Preferences) -> io::Result<()> {
    let mut updates = Vec::with_capacity(Module::ALL.len() + WorkspaceTab::ALL.len() + 12);
    updates.push(("lang".to_string(), prefs.lang.code().to_string()));
    for module in Module::ALL {
        updates.push((
            format!("module_{}", module.key()),
            if prefs.modules.is_enabled(module) {
                "on"
            } else {
                "off"
            }
            .to_string(),
        ));
    }
    updates.push(("modules_open".to_string(), prefs.modules.open_keys()));
    let workspace = &prefs.workspace;
    updates.push((
        "sidebar_width".to_string(),
        workspace.sidebar_width.to_string(),
    ));
    updates.push((
        "inspector_width".to_string(),
        workspace.inspector_width.to_string(),
    ));
    updates.push((
        "sidebar_open".to_string(),
        if workspace.sidebar_open {
            "true"
        } else {
            "false"
        }
        .to_string(),
    ));
    updates.push((
        "inspector_open".to_string(),
        if workspace.inspector_open {
            "true"
        } else {
            "false"
        }
        .to_string(),
    ));
    for (ix, (tab, _, _)) in WorkspaceTab::ALL.iter().enumerate() {
        updates.push((
            format!("layout_{}", tab.key()),
            workspace.layouts[ix].key().to_string(),
        ));
    }
    updates.push((
        "dose_orientation".to_string(),
        workspace.dose_orientation.key().to_string(),
    ));
    updates.push((
        "dose_image_mode".to_string(),
        workspace.dose_image_mode.key().to_string(),
    ));
    updates.push((
        "analysis_mode".to_string(),
        workspace.analysis_mode.key().to_string(),
    ));
    updates.push(("dvh_sort".to_string(), workspace.dvh_sort.clone()));
    write_replaced(path, &updates)
}

/// 保留无关行与注释；被替换的键（含重复行）折叠为一行，缺失键追加到末尾。
fn write_replaced(path: &Path, updates: &[(String, String)]) -> io::Result<()> {
    let contents = if regular_file_or_missing(path)? {
        fs::read_to_string(path)?
    } else {
        String::new()
    };
    let mut updated = String::new();
    let mut emitted: HashSet<&str> = HashSet::new();
    for line in contents.split_inclusive('\n') {
        if let Some((key, _)) = line.split_once('=') {
            let key = key.trim();
            if let Some((updated_key, value)) =
                updates.iter().find(|(candidate, _)| candidate == key)
            {
                if !emitted.contains(key) {
                    updated.push_str(&format!("{updated_key}={value}\n"));
                    emitted.insert(key);
                }
                continue;
            }
        }
        updated.push_str(line);
    }
    for (key, value) in updates {
        if !emitted.contains(key.as_str()) {
            if !updated.is_empty() && !updated.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str(&format!("{key}={value}\n"));
        }
    }
    write_atomic(path, &updated)
}

fn write_atomic(path: &Path, updated: &str) -> io::Result<()> {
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

    #[test]
    fn module_prefs_round_trip_and_default_when_absent() {
        let directory = TempDirectory::new();
        let path = directory.config();
        // 无模块行时取默认：全部开启、全部展开。
        let prefs = load_all_from(&path);
        assert_eq!(prefs.modules, ModulePrefs::default());

        let mut prefs = Preferences::default();
        prefs.modules.open.remove(&Module::Dvh);
        // 关闭模块的展开状态不持久化（open_keys 过滤），两侧保持一致。
        prefs.modules.enabled.remove(&Module::Export);
        prefs.modules.open.remove(&Module::Export);
        save_all_to(&path, &prefs).unwrap();
        let loaded = load_all_from(&path);
        assert_eq!(loaded.modules, prefs.modules);
        // open 集合不携带被关闭模块的展开状态。
        assert!(!loaded.modules.is_open(Module::Export));
    }

    #[test]
    fn workspace_prefs_default_when_absent_and_round_trip() {
        let directory = TempDirectory::new();
        let path = directory.config();
        // 无工作区行时取默认：侧栏开启、检查器关闭、各页默认布局。
        let prefs = load_all_from(&path);
        assert_eq!(prefs.workspace, WorkspacePrefs::default());

        let mut prefs = Preferences::default();
        prefs.workspace.sidebar_width = 320.;
        prefs.workspace.inspector_width = 300.;
        prefs.workspace.sidebar_open = false;
        prefs.workspace.inspector_open = true;
        prefs.workspace.layouts[2] = ViewerLayout::Dvh;
        prefs.workspace.dose_orientation = DoseOrientation::Horizontal;
        prefs.workspace.dose_image_mode = DoseImageMode::ThreeView;
        prefs.workspace.analysis_mode = AnalysisMode::Statistics;
        prefs.workspace.dvh_sort = "ascending".to_string();
        save_all_to(&path, &prefs).unwrap();
        assert_eq!(load_all_from(&path), prefs);
    }

    #[test]
    fn invalid_workspace_values_fall_back_to_defaults() {
        let directory = TempDirectory::new();
        let path = directory.config();
        fs::write(
            &path,
            "sidebar_width=abc\ninspector_width=99999\nsidebar_open=maybe\nlayout_dose=bogus\ndose_orientation=sideways\ndvh_sort=\n",
        )
        .unwrap();
        let workspace = load_all_from(&path).workspace;
        assert_eq!(workspace.sidebar_width, SIDEBAR_WIDTH_DEFAULT);
        // 越界宽度钳制到上限而不是丢弃。
        assert_eq!(workspace.inspector_width, PANEL_WIDTH_MAX);
        assert!(!workspace.sidebar_open);
        assert!(!workspace.inspector_open);
        // Dose 页槽位随标签顺序变化；按 key 定位，避免硬编码索引。
        let dose_ix = WorkspaceTab::ALL
            .iter()
            .position(|(tab, _, _)| *tab == WorkspaceTab::Dose)
            .unwrap();
        assert_eq!(
            workspace.layouts[dose_ix],
            WorkspaceTab::Dose.default_layout()
        );
        assert_eq!(workspace.dose_orientation, DoseOrientation::Vertical);
        assert_eq!(workspace.dvh_sort, "");
    }

    #[test]
    fn save_all_preserves_unknown_lines_and_collapses_duplicates() {
        let directory = TempDirectory::new();
        let path = directory.config();
        fs::write(
            &path,
            "# keep\nfuture=keep\nmodule_plan=off\nmodule_plan=on\nother=value",
        )
        .unwrap();
        let prefs = Preferences::default();
        save_all_to(&path, &prefs).unwrap();
        let loaded = load_all_from(&path);
        assert_eq!(loaded.modules, ModulePrefs::default());
        let raw = fs::read_to_string(&path).unwrap();
        assert_eq!(
            raw.matches("module_plan=").count(),
            1,
            "duplicated module key must collapse to one line: {raw}"
        );
        assert!(raw.contains("# keep\n"), "comments must survive: {raw}");
        assert!(
            raw.contains("future=keep"),
            "unknown keys must survive: {raw}"
        );
    }
}
