//! 右侧模块面板的枚举与持久化偏好。
//!
//! `Module::ALL` 的顺序即面板顺序；渲染分发见 `app.rs` 的 `module_section`。
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Module {
    Plan,
    Structures,
    Isodose,
    Window,
    Dvh,
    Wash,
    Export,
    Spatial,
}

impl Module {
    /// 面板顺序即此数组顺序；新增模块需同步 ALL、key/label 与 app.rs 分发分支。
    pub const ALL: [Module; 8] = [
        Module::Plan,
        Module::Structures,
        Module::Isodose,
        Module::Window,
        Module::Dvh,
        Module::Wash,
        Module::Export,
        Module::Spatial,
    ];

    /// 持久化与 UI 事件使用的稳定键。
    pub fn key(self) -> &'static str {
        match self {
            Module::Plan => "plan",
            Module::Structures => "structures",
            Module::Isodose => "isodose",
            Module::Window => "window",
            Module::Dvh => "dvh",
            Module::Wash => "wash",
            Module::Export => "export",
            Module::Spatial => "spatial",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Module::Plan => "计划信息",
            Module::Structures => "结构",
            Module::Isodose => "等剂量",
            Module::Window => "窗宽窗位",
            Module::Dvh => "DVH",
            Module::Wash => "剂量叠加",
            Module::Export => "导出",
            Module::Spatial => "空间定位",
        }
    }

    pub fn from_key(key: &str) -> Option<Module> {
        Self::ALL.iter().copied().find(|m| m.key() == key)
    }
}

/// 模块开关（enabled）与展开（open）状态；两者均持久化到 settings.conf。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModulePrefs {
    pub enabled: BTreeSet<Module>,
    pub open: BTreeSet<Module>,
}

impl Default for ModulePrefs {
    fn default() -> Self {
        Self {
            enabled: Module::ALL.iter().copied().collect(),
            open: Module::ALL.iter().copied().collect(),
        }
    }
}

impl ModulePrefs {
    pub fn is_enabled(&self, m: Module) -> bool {
        self.enabled.contains(&m)
    }

    pub fn is_open(&self, m: Module) -> bool {
        self.open.contains(&m)
    }

    /// 模块开启且区段展开时，其关注的 ROI 才参与视图加粗联动。
    pub fn focus_source(&self, m: Module) -> bool {
        self.is_enabled(m) && self.is_open(m)
    }

    /// 展开区段的持久化值：仅包含开启模块的键，逗号分隔。
    pub fn open_keys(&self) -> String {
        let keys: Vec<&str> = self
            .open
            .iter()
            .filter(|m| self.is_enabled(**m))
            .map(|m| m.key())
            .collect();
        keys.join(",")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn keys_are_unique_and_round_trip() {
        let keys: HashSet<&str> = Module::ALL.iter().map(|m| m.key()).collect();
        assert_eq!(keys.len(), Module::ALL.len());
        for m in Module::ALL {
            assert_eq!(Module::from_key(m.key()), Some(m));
        }
        assert_eq!(Module::from_key("nope"), None);
    }

    #[test]
    fn default_prefs_enable_and_open_every_module() {
        let prefs = ModulePrefs::default();
        for m in Module::ALL {
            assert!(prefs.is_enabled(m), "{m:?} should be enabled by default");
            assert!(prefs.is_open(m), "{m:?} should be open by default");
        }
        assert!(!prefs.open_keys().is_empty());
    }
}
