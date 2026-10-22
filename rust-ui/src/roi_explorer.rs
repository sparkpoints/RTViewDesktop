//! ROI 分类由用户明确指定；所有状态绑定结构 UID + ROI number，不按名称猜测。
use rtview_core::RoiId;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RoiGroup {
    #[default]
    Unassigned,
    Targets,
    Oar,
    Other,
}

impl RoiGroup {
    pub const ALL: [Self; 4] = [Self::Unassigned, Self::Targets, Self::Oar, Self::Other];
    pub fn label(self) -> &'static str {
        match self {
            Self::Unassigned => "未分类",
            Self::Targets => "Targets",
            Self::Oar => "OAR",
            Self::Other => "其他",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Self::Unassigned => "unassigned",
            Self::Targets => "targets",
            Self::Oar => "oar",
            Self::Other => "other",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisibilityState {
    Hidden,
    Mixed,
    Visible,
}

impl VisibilityState {
    pub fn from_values(values: impl IntoIterator<Item = bool>) -> Self {
        let mut shown = false;
        let mut hidden = false;
        for visible in values {
            shown |= visible;
            hidden |= !visible;
        }
        match (shown, hidden) {
            (true, true) => Self::Mixed,
            (true, false) => Self::Visible,
            _ => Self::Hidden,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Hidden => "隐藏",
            Self::Mixed => "混合",
            Self::Visible => "全部",
        }
    }
}

#[derive(Default)]
pub struct RoiExplorer {
    pub query: String,
    pub filter: Option<RoiGroup>,
    groups: HashMap<RoiId, RoiGroup>,
    solos: [Option<HashMap<RoiId, bool>>; 3],
    source: Option<(String, String, String)>,
}

impl RoiExplorer {
    /// 同一研究的相同 STRUCT 内容可保留用户分类；不同来源清理 Solo/分类。
    pub fn bind_source(&mut self, ct: &str, structure: &str, revision: &str) -> bool {
        let source = (ct.to_owned(), structure.to_owned(), revision.to_owned());
        if self.source.as_ref() == Some(&source) {
            return false;
        }
        self.source = Some(source);
        self.groups.clear();
        self.filter = None;
        self.solos = Default::default();
        true
    }
    pub fn group(&self, id: &RoiId) -> RoiGroup {
        self.groups.get(id).copied().unwrap_or_default()
    }
    pub fn assign(&mut self, id: RoiId, group: RoiGroup) {
        self.groups.insert(id, group);
    }
    pub fn matches(&self, id: &RoiId, name: &str) -> bool {
        let query = self.query.trim().to_lowercase();
        let text_matches = if let Some(uid) = query.strip_prefix("uid:") {
            id.struct_uid.to_lowercase().contains(uid.trim())
        } else if let Some(number) = query.strip_prefix('#') {
            id.number.to_string() == number.trim()
        } else {
            query.is_empty()
                || name.to_lowercase().contains(&query)
                || id.number.to_string().contains(&query)
        };
        self.filter.is_none_or(|group| self.group(id) == group) && text_matches
    }
    pub fn save_solo(&mut self, column: usize, states: impl IntoIterator<Item = (RoiId, bool)>) {
        if self.solos[column].is_none() {
            self.solos[column] = Some(states.into_iter().collect());
        }
    }
    pub fn take_solo(&mut self, column: usize) -> Option<HashMap<RoiId, bool>> {
        self.solos[column].take()
    }
    pub fn has_solo(&self, column: usize) -> bool {
        self.solos[column].is_some()
    }
    pub fn clear_solo(&mut self, column: usize) {
        self.solos[column] = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identity_groups_search_and_solo_are_scoped_to_source_and_channel() {
        assert_eq!(VisibilityState::from_values([]), VisibilityState::Hidden);
        assert_eq!(
            VisibilityState::from_values([true, false]),
            VisibilityState::Mixed
        );
        assert_eq!(
            VisibilityState::from_values([true, true]),
            VisibilityState::Visible
        );
        let real_id = RoiId {
            struct_uid: "1.2.826.2".into(),
            number: 1,
        };
        let mut search = RoiExplorer {
            query: "2".into(),
            ..Default::default()
        };
        assert!(!search.matches(&real_id, "same"));
        search.query = "uid:1.2".into();
        assert!(search.matches(&real_id, "same"));
        search.query = "#1".into();
        assert!(search.matches(&real_id, "same"));
        let a = RoiId {
            struct_uid: "a".into(),
            number: 1,
        };
        let b = RoiId {
            struct_uid: "b".into(),
            number: 1,
        };
        let mut explorer = RoiExplorer::default();
        explorer.bind_source("ct", "a", "r1");
        explorer.assign(a.clone(), RoiGroup::Targets);
        assert_eq!(explorer.group(&b), RoiGroup::Unassigned);
        explorer.query = "同名".into();
        assert!(explorer.matches(&a, "同名"));
        explorer.filter = Some(RoiGroup::Targets);
        assert!(!explorer.matches(&b, "同名"));
        explorer.save_solo(0, [(a.clone(), false)]);
        explorer.save_solo(0, [(a.clone(), true)]);
        assert!(!explorer.has_solo(1));
        assert!(!explorer.take_solo(0).unwrap()[&a]);
        assert!(!explorer.bind_source("ct", "a", "r1"));
        assert_eq!(explorer.group(&a), RoiGroup::Targets);
        assert!(explorer.bind_source("ct", "a", "r2"));
        assert_eq!(explorer.group(&a), RoiGroup::Unassigned);
    }
}
