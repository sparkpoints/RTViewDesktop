use crate::lang::{Lang, Strings, strings};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

use rtview_core::{DicomData, RtObjectInfo};

/// 展示层的组织树；只有 `object` 指向扫描列表中的可选对象。
#[derive(Clone, Debug)]
pub(crate) struct DisplayNode {
    pub key: String,
    pub label: String,
    pub object: Option<usize>,
    pub loaded_struct: bool,
    pub children: Vec<DisplayNode>,
}

#[cfg(test)]
impl DisplayNode {
    /// 仅聚合本节点和真实后代，不沿 PLAN/DOSE 的祖先寻找结构。
    pub fn contains_loaded_struct(&self) -> bool {
        self.loaded_struct || self.children.iter().any(Self::contains_loaded_struct)
    }
}

/// 树模型缓存：按生成代数失效，避免每帧重建树；`build_count` 供单测统计构建次数。
pub(crate) struct TreeModel {
    generation: Cell<u64>,
    cached: RefCell<Option<(u64, Arc<Vec<DisplayNode>>)>>,
    build_count: Cell<u64>,
}

impl TreeModel {
    pub(crate) fn new() -> Self {
        Self {
            generation: Cell::new(0),
            cached: RefCell::new(None),
            build_count: Cell::new(0),
        }
    }

    /// 数据重载/关闭研究/语言切换时调用；缓存槽同步清空，下次 `nodes` 重建。
    pub(crate) fn invalidate(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.cached.borrow_mut().take();
    }

    /// 返回缓存树；仅当生成代数不匹配时重建。Arc 克隆，调用方不复制树。
    pub(crate) fn nodes(
        &self,
        objects: &[RtObjectInfo],
        data: Option<&DicomData>,
        lang: Lang,
    ) -> Arc<Vec<DisplayNode>> {
        let generation = self.generation.get();
        if let Some((built, nodes)) = self.cached.borrow().as_ref() {
            if *built == generation {
                return nodes.clone();
            }
        }
        let nodes = Arc::new(flat_tree_in(objects, data, lang));
        self.build_count.set(self.build_count.get() + 1);
        *self.cached.borrow_mut() = Some((generation, nodes.clone()));
        nodes
    }

    #[cfg(test)]
    pub(crate) fn build_count(&self) -> u64 {
        self.build_count.get()
    }

    /// 当前缓存槽内容（可能为 None）；供测试断言缓存命中/失效。
    #[cfg(test)]
    pub(crate) fn cached(&self) -> Option<Arc<Vec<DisplayNode>>> {
        self.cached
            .borrow()
            .as_ref()
            .map(|(_, nodes)| nodes.clone())
    }
}

/// 树行事件统一入口：鼠标点击与键盘导航聚合到这里，由 app 层单点应用。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TreeEvent {
    /// 展开/收起给定 key 的节点（key 含 `data:` 前缀，与 display_collapsed 一致）。
    Toggle(String),
    /// 聚焦给定 key 的节点；对象行同时打开对象详情。
    Activate(String),
    /// 键盘导航（同层步进 / 层级展开收起）。
    Move(TreeDirection),
    /// 清除当前选择（ROI 选择与树焦点）。
    Clear,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum TreeDirection {
    Up,
    Down,
    Left,
    Right,
}

/// UID 引用链连带：与给定对象相互声明引用的对象索引集合。
/// RTSTRUCT 连带其直接引用的计划及这些计划引用的剂量；RTPLAN 连带其引用的结构与引用它的剂量；
/// RTDOSE 连带其引用的计划与该计划引用的结构。只按声明 UID（类型 + UID 精确匹配）跟随，
/// 重复或缺失对象不猜测关联。
pub(crate) fn related_object_indices(objects: &[RtObjectInfo], focused: usize) -> Vec<usize> {
    let Some(object) = objects.get(focused) else {
        return Vec::new();
    };
    let mut related = Vec::new();
    match object.modality.as_str() {
        "RTSTRUCT" => {
            let mut plan_uids: Vec<&str> = Vec::new();
            for (index, other) in objects.iter().enumerate() {
                if other.modality == "RTPLAN"
                    && !object.uid.is_empty()
                    && other.ref_struct_uid == object.uid
                {
                    push_related(&mut related, focused, index);
                    if !other.uid.is_empty() {
                        plan_uids.push(other.uid.as_str());
                    }
                }
            }
            for (index, other) in objects.iter().enumerate() {
                if other.modality == "RTDOSE" && plan_uids.contains(&other.ref_plan_uid.as_str()) {
                    push_related(&mut related, focused, index);
                }
            }
        }
        "RTPLAN" => {
            if !object.ref_struct_uid.is_empty() {
                for (index, other) in objects.iter().enumerate() {
                    if other.modality == "RTSTRUCT" && other.uid == object.ref_struct_uid {
                        push_related(&mut related, focused, index);
                    }
                }
            }
            for (index, other) in objects.iter().enumerate() {
                if other.modality == "RTDOSE"
                    && !object.uid.is_empty()
                    && other.ref_plan_uid == object.uid
                {
                    push_related(&mut related, focused, index);
                }
            }
        }
        "RTDOSE" => {
            let mut plan_index = None;
            if !object.ref_plan_uid.is_empty() {
                for (index, other) in objects.iter().enumerate() {
                    if other.modality == "RTPLAN" && other.uid == object.ref_plan_uid {
                        push_related(&mut related, focused, index);
                        plan_index = Some(index);
                    }
                }
            }
            if let Some(plan_index) = plan_index {
                let plan = &objects[plan_index];
                if !plan.ref_struct_uid.is_empty() {
                    for (index, other) in objects.iter().enumerate() {
                        if other.modality == "RTSTRUCT" && other.uid == plan.ref_struct_uid {
                            push_related(&mut related, focused, index);
                        }
                    }
                }
            }
        }
        _ => {}
    }
    related
}

fn push_related(related: &mut Vec<usize>, focused: usize, index: usize) {
    if index != focused && !related.contains(&index) {
        related.push(index);
    }
}

/// 单个 RT 对象的展示节点；平铺树与嵌套树共用，键/标签语义一致。
fn object_display_node(
    object: &RtObjectInfo,
    index: usize,
    data: Option<&DicomData>,
    labels: &Strings,
    duplicate: bool,
) -> DisplayNode {
    let loaded_struct = object.modality == "RTSTRUCT"
        && !duplicate
        && !object.uid.is_empty()
        && data.is_some_and(|data| data.struct_uid == object.uid);
    let name = if object.label.trim().is_empty() {
        object.file_name.as_str()
    } else {
        object.label.as_str()
    };
    let kind = match object.modality.as_str() {
        "RTPLAN" => labels.text("RTPLAN 计划"),
        "RTDOSE" => labels.text("RTDOSE 剂量"),
        _ => object.modality.as_str(),
    };
    let mut label = if name.is_empty() {
        kind.to_owned()
    } else {
        format!("{kind} {name}")
    };
    if object.modality == "RTSTRUCT" {
        label.push_str(if loaded_struct {
            labels.text("（已加载）")
        } else {
            labels.text("（待加载验证）")
        });
    }
    if matches!(object.modality.as_str(), "RTPLAN" | "RTDOSE") {
        let matches_loaded = !object.uid.is_empty()
            && data.is_some_and(|data| {
                let uid = if object.modality == "RTPLAN" {
                    &data.plan_uid
                } else {
                    &data.dose_uid
                };
                uid == &object.uid
            });
        label.push_str(if matches_loaded && duplicate {
            labels.text("（已加载 UID，具体对象有歧义）")
        } else if matches_loaded {
            labels.text("（当前已加载）")
        } else {
            labels.text("（未加载）")
        });
    }
    if duplicate && !object.uid.is_empty() {
        label.push_str(labels.text("（UID 重复，引用有歧义）"));
    }
    let prefix = match object.modality.as_str() {
        "RTSTRUCT" | "RTPLAN" | "RTDOSE" => object.modality.clone(),
        _ => format!("object:{}", key_component(&object.modality)),
    };
    let mut key = format!("{prefix}:{}", key_component(&object.uid));
    if duplicate || object.uid.is_empty() {
        key.push_str(&format!("#object:{index}"));
    }
    DisplayNode {
        key,
        label,
        object: Some(index),
        loaded_struct,
        children: Vec::new(),
    }
}

/// P5 #1：RustStation 式平铺树——患者根节点；CT/RP/RD/RS 同级平铺；
/// 依赖关系（RP→RS、RD→RP）由 related_object_indices 后台计算用于连带高亮，不嵌套。
pub(crate) fn flat_tree_in(
    objects: &[RtObjectInfo],
    data: Option<&DicomData>,
    lang: Lang,
) -> Vec<DisplayNode> {
    let labels = strings(lang);
    let mut by_uid: HashMap<(&str, &str), usize> = HashMap::new();
    for object in objects {
        *by_uid.entry((&object.modality, &object.uid)).or_default() += 1;
    }

    // 分组容器：CT 组始终存在（唯一影像序列）；RS/RD/RP 组仅在有对象时出现。
    // 同级顺序：CT → 结构集（第 2 位）→ 剂量 → 计划。
    let ct_group = DisplayNode {
        key: "group-ct".into(),
        label: format!("CT ({})", usize::from(data.is_some())),
        object: None,
        loaded_struct: false,
        children: vec![DisplayNode {
            key: "ct".into(),
            label: match data {
                Some(data) => {
                    format!("CT {} × {} × {}", data.width, data.height, data.slice_count)
                }
                None => format!("CT · {}", labels.text("暂无影像数据")),
            },
            object: None,
            loaded_struct: false,
            children: Vec::new(),
        }],
    };

    let mut rs_children: Vec<DisplayNode> = Vec::new();
    let mut rd_children: Vec<DisplayNode> = Vec::new();
    let mut rp_children: Vec<DisplayNode> = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        let duplicate = by_uid[&(object.modality.as_str(), object.uid.as_str())] > 1;
        let node = object_display_node(object, index, data, labels, duplicate);
        match object.modality.as_str() {
            "RTSTRUCT" => rs_children.push(node),
            "RTDOSE" => rd_children.push(node),
            "RTPLAN" => rp_children.push(node),
            _ => {}
        }
    }
    // 快照仍可提供 ROI：扫描列表中无对应对象的已加载结构容器，归入结构集组。
    if let Some(data) = data {
        if !data.struct_uid.is_empty()
            && !objects
                .iter()
                .any(|object| object.modality == "RTSTRUCT" && object.uid == data.struct_uid)
        {
            rs_children.push(DisplayNode {
                key: format!("RTSTRUCT:{}", key_component(&data.struct_uid)),
                label: labels
                    .text("RTSTRUCT 当前已加载结构（扫描列表中无对应对象）")
                    .into(),
                object: None,
                loaded_struct: true,
                children: Vec::new(),
            });
        }
    }

    let group = |key: &str, label: String, children: Vec<DisplayNode>| DisplayNode {
        key: key.into(),
        label,
        object: None,
        loaded_struct: false,
        children,
    };
    let mut groups = vec![ct_group];
    if !rs_children.is_empty() {
        groups.push(group(
            "group-rs",
            format!("{} ({})", labels.text("结构集"), rs_children.len()),
            rs_children,
        ));
    }
    if !rd_children.is_empty() {
        groups.push(group(
            "group-rd",
            format!("{} ({})", labels.text("剂量"), rd_children.len()),
            rd_children,
        ));
    }
    if !rp_children.is_empty() {
        groups.push(group(
            "group-rp",
            format!("{} ({})", labels.text("计划"), rp_children.len()),
            rp_children,
        ));
    }

    vec![DisplayNode {
        key: "patient".into(),
        label: match data {
            Some(data) => format!("{} · {}", data.patient_name, data.patient_id),
            None => labels.text("暂无影像数据").into(),
        },
        object: None,
        loaded_struct: false,
        children: groups,
    }]
}

/// CT 仅组织当前研究的影像与 RT 对象，不代表已验证 STRUCT 的影像引用。
/// 调用方应传入最后一次成功加载的快照，而不是尚未完成的选择目标。
#[cfg(test)]
pub(crate) fn display_tree(objects: &[RtObjectInfo], data: Option<&DicomData>) -> Vec<DisplayNode> {
    display_tree_in(objects, data, Lang::Cn)
}

#[cfg(test)]
pub(crate) fn display_tree_in(
    objects: &[RtObjectInfo],
    data: Option<&DicomData>,
    lang: Lang,
) -> Vec<DisplayNode> {
    let labels = strings(lang);
    let mut nodes = vec![DisplayNode {
        key: "ct".into(),
        label: if data.is_some() {
            labels.text("当前研究影像（仅组织容器）")
        } else {
            labels.text("研究影像（尚未加载）")
        }
        .into(),
        object: None,
        loaded_struct: false,
        children: Vec::new(),
    }];
    let mut parents = vec![None];
    let mut by_uid: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
    for (index, object) in objects.iter().enumerate() {
        by_uid
            .entry((&object.modality, &object.uid))
            .or_default()
            .push(index + 1);
    }

    for (index, object) in objects.iter().enumerate() {
        let duplicate = by_uid[&(object.modality.as_str(), object.uid.as_str())].len() > 1;
        nodes.push(object_display_node(object, index, data, labels, duplicate));
        parents.push(None);
    }

    // 快照仍可提供 ROI，即使扫描列表没有对应对象；该节点不可用于对象选择。
    if let Some(data) = data {
        if !by_uid.contains_key(&("RTSTRUCT", data.struct_uid.as_str())) {
            let index = push_container(
                &mut nodes,
                &mut parents,
                format!("RTSTRUCT:{}", key_component(&data.struct_uid)),
                labels
                    .text("RTSTRUCT 当前已加载结构（扫描列表中无对应对象）")
                    .into(),
                0,
            );
            nodes[index].loaded_struct = true;
            by_uid.insert(("RTSTRUCT", data.struct_uid.as_str()), vec![index]);
        }
    }

    let mut unassociated = None;
    let mut unresolved: HashMap<(&str, &str), usize> = HashMap::new();
    for (index, object) in objects.iter().enumerate() {
        let (parent_modality, reference) = match object.modality.as_str() {
            "RTSTRUCT" => {
                parents[index + 1] = Some(0);
                continue;
            }
            "RTPLAN" => ("RTSTRUCT", object.ref_struct_uid.as_str()),
            "RTDOSE" => ("RTPLAN", object.ref_plan_uid.as_str()),
            _ => ("", ""),
        };
        let parent = if reference.is_empty() {
            unassociated_node(&mut nodes, &mut parents, &mut unassociated, lang)
        } else {
            let candidates = by_uid.get(&(parent_modality, reference));
            if let Some(candidates) = candidates.filter(|candidates| candidates.len() == 1) {
                candidates[0]
            } else if let Some(parent) = unresolved.get(&(parent_modality, reference)) {
                *parent
            } else {
                let parent = if parent_modality == "RTSTRUCT" {
                    0
                } else {
                    unassociated_node(&mut nodes, &mut parents, &mut unassociated, lang)
                };
                let reason = if candidates.is_some() {
                    labels.text("引用有歧义，存在多个同 UID 对象")
                } else {
                    labels.text("引用对象缺失")
                };
                let placeholder = push_container(
                    &mut nodes,
                    &mut parents,
                    format!("reference:{parent_modality}:{}", key_component(reference)),
                    format!("{parent_modality} {reason}"),
                    parent,
                );
                unresolved.insert((parent_modality, reference), placeholder);
                placeholder
            }
        };
        parents[index + 1] = Some(parent);
    }

    let mut children = vec![Vec::new(); nodes.len()];
    for (child, parent) in parents.into_iter().enumerate() {
        if let Some(parent) = parent {
            children[parent].push(child);
        }
    }
    // 只统计按真实引用挂载的剂量；空引用、缺失或歧义引用不归入任何实际计划。
    for (index, object) in objects.iter().enumerate() {
        if object.modality == "RTPLAN" {
            let count = children[index + 1]
                .iter()
                .filter(|&&child| {
                    nodes[child]
                        .object
                        .is_some_and(|index| objects[index].modality == "RTDOSE")
                })
                .count();
            nodes[index + 1]
                .label
                .push_str(&format!(" · {} {count}", labels.text("关联剂量数：")));
        }
    }
    let mut nodes: Vec<_> = nodes.into_iter().map(Some).collect();
    vec![take_subtree(0, &mut nodes, &children)]
}

/// 检查最后一次成功加载的组合与文件声明；返回可交给 `Strings::text` 的文案 key。
/// UID 按完整字符串及对象类型精确匹配，缺失或重复对象只能提示无法确认，不猜测关联。
/// 空的子对象 UID 表示未加载，不检查该条关系；此函数不改变树或选择状态。
pub(crate) fn loaded_relationship_warnings(
    objects: &[RtObjectInfo],
    struct_uid: &str,
    plan_uid: &str,
    dose_uid: &str,
) -> Vec<&'static str> {
    let unique_object = |modality: &str, uid: &str| {
        let mut candidates = objects
            .iter()
            .filter(|object| object.modality == modality && object.uid == uid);
        let first = candidates.next();
        first.filter(|_| candidates.next().is_none())
    };
    let mut warnings = Vec::new();
    for (modality, uid, parent_modality, parent_uid, unavailable, undeclared, mismatch) in [
        (
            "RTPLAN",
            plan_uid,
            "RTSTRUCT",
            struct_uid,
            "当前 PLAN→STRUCT 关系无法确认（扫描对象缺失或 UID 重复）",
            "当前 PLAN 未声明 STRUCT 引用，不能确认与已加载结构的关联",
            "当前已加载 PLAN / STRUCT 组合与文件声明不一致",
        ),
        (
            "RTDOSE",
            dose_uid,
            "RTPLAN",
            plan_uid,
            "当前 DOSE→PLAN 关系无法确认（扫描对象缺失或 UID 重复）",
            "当前 DOSE 未声明 PLAN 引用，不能确认与已加载计划的关联",
            "当前已加载 DOSE / PLAN 组合与文件声明不一致",
        ),
    ] {
        if uid.is_empty() {
            continue;
        }
        let Some(object) = unique_object(modality, uid) else {
            warnings.push(unavailable);
            continue;
        };
        let reference = if modality == "RTPLAN" {
            object.ref_struct_uid.as_str()
        } else {
            object.ref_plan_uid.as_str()
        };
        if reference.is_empty() {
            warnings.push(undeclared);
        } else if reference != parent_uid {
            warnings.push(mismatch);
        } else if unique_object(parent_modality, parent_uid).is_none() {
            warnings.push(unavailable);
        }
    }
    warnings
}

// 转义分隔符，避免异常 UID 与重复对象的索引后缀发生 key 冲突。
fn key_component(value: &str) -> String {
    value
        .replace('%', "%25")
        .replace(':', "%3A")
        .replace('#', "%23")
}

#[cfg(test)]
fn push_container(
    nodes: &mut Vec<DisplayNode>,
    parents: &mut Vec<Option<usize>>,
    key: String,
    label: String,
    parent: usize,
) -> usize {
    let index = nodes.len();
    nodes.push(DisplayNode {
        key,
        label,
        object: None,
        loaded_struct: false,
        children: Vec::new(),
    });
    parents.push(Some(parent));
    index
}

#[cfg(test)]
fn unassociated_node(
    nodes: &mut Vec<DisplayNode>,
    parents: &mut Vec<Option<usize>>,
    unassociated: &mut Option<usize>,
    lang: Lang,
) -> usize {
    let labels = strings(lang);
    *unassociated.get_or_insert_with(|| {
        push_container(
            nodes,
            parents,
            "unassociated".into(),
            labels.text("未关联对象（引用为空或父级未知）").into(),
            0,
        )
    })
}

#[cfg(test)]
fn take_subtree(
    index: usize,
    nodes: &mut [Option<DisplayNode>],
    children: &[Vec<usize>],
) -> DisplayNode {
    let mut node = nodes[index].take().expect("display node has one parent");
    node.children = children[index]
        .iter()
        .map(|&child| take_subtree(child, nodes, children))
        .collect();
    node
}

#[cfg(test)]
mod language_tests {
    use super::*;

    #[test]
    fn language_changes_only_labels_not_keys_references_or_source_names() {
        let session = rtview_core::StudySession::demo();
        let data = session.snapshot();
        let mut objects = session.rt_objects().to_vec();
        for object in &mut objects {
            object.label = "取消 {source name}".into();
        }
        let cn = display_tree_in(&objects, Some(&data), Lang::Cn);
        let en = display_tree_in(&objects, Some(&data), Lang::En);
        fn compare(cn: &DisplayNode, en: &DisplayNode) {
            assert_eq!(
                (&cn.key, cn.object, cn.loaded_struct),
                (&en.key, en.object, en.loaded_struct)
            );
            assert_eq!(cn.children.len(), en.children.len());
            if cn.object.is_some() {
                assert!(en.label.contains("取消 {source name}"));
            }
            for (a, b) in cn.children.iter().zip(&en.children) {
                compare(a, b);
            }
        }
        compare(&cn[0], &en[0]);
        assert_eq!(en[0].label, "Current study image (container only)");
        assert_ne!(cn[0].label, en[0].label);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtview_core::StudySession;
    use std::collections::HashSet;

    fn object(modality: &str, uid: &str, reference: &str) -> RtObjectInfo {
        RtObjectInfo {
            uid: uid.into(),
            modality: modality.into(),
            label: "测试对象".into(),
            description: String::new(),
            file_path: Default::default(),
            file_name: "fallback.dcm".into(),
            roi_count: 0,
            total_dose: 0.0,
            ref_plan_uid: if modality == "RTDOSE" {
                reference.into()
            } else {
                String::new()
            },
            ref_struct_uid: if modality == "RTPLAN" {
                reference.into()
            } else {
                String::new()
            },
            ref_fraction_groups: Vec::new(),
            content_revision: String::new(),
        }
    }

    fn flatten(nodes: &[DisplayNode]) -> Vec<&DisplayNode> {
        nodes
            .iter()
            .flat_map(|node| std::iter::once(node).chain(flatten(&node.children)))
            .collect()
    }

    fn find(nodes: &[DisplayNode], object: usize) -> &DisplayNode {
        flatten(nodes)
            .into_iter()
            .find(|node| node.object == Some(object))
            .unwrap()
    }

    fn assert_objects_and_keys(nodes: &[DisplayNode], count: usize) {
        let all = flatten(nodes);
        let mut indices: Vec<_> = all.iter().filter_map(|node| node.object).collect();
        indices.sort_unstable();
        assert_eq!(indices, (0..count).collect::<Vec<_>>());
        assert_eq!(
            all.iter()
                .map(|node| &node.key)
                .collect::<HashSet<_>>()
                .len(),
            all.len()
        );
    }

    #[test]
    fn normal_chain_uses_original_indices() {
        let session = StudySession::demo();
        let data = session.snapshot();
        let objects = session.rt_objects();
        let nodes = display_tree(objects, Some(&data));
        assert_eq!(nodes[0].key, "ct");
        let structure = &nodes[0].children[0];
        assert_eq!(structure.object, Some(0));
        assert_eq!(structure.key, "RTSTRUCT:demo.struct");
        let plan = &structure.children[0];
        assert_eq!(plan.object, Some(1));
        assert_eq!(plan.children[0].object, Some(2));
        assert!(plan.label.contains("RTPLAN 计划"));
        assert!(plan.label.contains("当前已加载"));
        assert!(plan.label.contains("关联剂量数： 1"));
        assert!(plan.children[0].label.contains("RTDOSE 剂量"));
        assert!(plan.children[0].label.contains("当前已加载"));
        assert!(nodes[0].contains_loaded_struct());
        assert!(structure.contains_loaded_struct());
        assert!(!plan.contains_loaded_struct());
        assert!(!plan.children[0].contains_loaded_struct());
        assert_objects_and_keys(&nodes, objects.len());
    }

    #[test]
    fn multiple_branches_and_childless_objects_are_preserved() {
        let objects = vec![
            object("RTDOSE", "d2", "p2"),
            object("RTSTRUCT", "s1", ""),
            object("RTPLAN", "p1", "s1"),
            object("RTSTRUCT", "s2", ""),
            object("RTPLAN", "p2", "s2"),
            object("RTPLAN", "p3", "s1"),
            object("RTDOSE", "d1", "p1"),
            object("RTSTRUCT", "s3", ""),
        ];
        let nodes = display_tree(&objects, None);
        assert_eq!(
            find(&nodes, 1)
                .children
                .iter()
                .map(|node| node.object)
                .collect::<Vec<_>>(),
            vec![Some(2), Some(5)]
        );
        assert_eq!(find(&nodes, 3).children[0].object, Some(4));
        assert_eq!(find(&nodes, 4).children[0].object, Some(0));
        assert!(find(&nodes, 5).children.is_empty());
        assert!(find(&nodes, 5).label.contains("关联剂量数： 0"));
        assert!(find(&nodes, 5).label.contains("未加载"));
        assert!(find(&nodes, 7).children.is_empty());
        assert!(find(&nodes, 1).label.contains("待加载验证"));
        assert!(!nodes[0].contains_loaded_struct());
        assert_objects_and_keys(&nodes, objects.len());
    }

    #[test]
    fn missing_and_empty_references_have_nonselectable_parents() {
        let objects = vec![
            object("RTPLAN", "p1", "secret-struct"),
            object("RTPLAN", "p2", "secret-struct"),
            object("RTDOSE", "d1", "secret-plan"),
            object("RTPLAN", "p3", ""),
            object("RTDOSE", "d2", ""),
            object("OTHER", "other", ""),
        ];
        let nodes = display_tree(&objects, None);
        let missing_structure = &nodes[0].children[0];
        assert!(missing_structure.label.contains("RTSTRUCT 引用对象缺失"));
        assert_eq!(missing_structure.object, None);
        assert_eq!(missing_structure.children.len(), 2);
        let unrelated = flatten(&nodes)
            .into_iter()
            .find(|node| node.key == "unassociated")
            .unwrap();
        assert_eq!(unrelated.object, None);
        assert!(unrelated.children.iter().any(|node| node.object == Some(3)));
        assert!(unrelated.children.iter().any(|node| node.object == Some(4)));
        let missing_plan = unrelated
            .children
            .iter()
            .find(|node| node.label.contains("RTPLAN 引用对象缺失"))
            .unwrap();
        assert_eq!(missing_plan.object, None);
        assert_eq!(missing_plan.children[0].object, Some(2));
        assert!(
            flatten(&nodes)
                .iter()
                .all(|node| !node.label.contains("secret-"))
        );
        assert_objects_and_keys(&nodes, objects.len());
    }

    #[test]
    fn ambiguous_uids_never_choose_first_and_matching_is_typed() {
        let objects = vec![
            object("RTSTRUCT", "shared", ""),
            object("RTSTRUCT", "shared", ""),
            object("RTPLAN", "p", "shared"),
            object("RTPLAN", "p", ""),
            object("RTDOSE", "dose", "p"),
            object("RTDOSE", "only-dose", ""),
            object("RTPLAN", "wrong-type", "only-dose"),
            object("RTSTRUCT", "only-struct", ""),
            object("RTDOSE", "wrong-type-dose", "only-struct"),
            object("RTSTRUCT", "unique", ""),
            object("RTPLAN", "unique", "unique"),
            object("RTDOSE", "typed-dose", "unique"),
        ];
        let nodes = display_tree(&objects, None);
        assert!(find(&nodes, 0).children.is_empty());
        assert!(find(&nodes, 1).children.is_empty());
        assert!(find(&nodes, 2).children.is_empty());
        assert!(find(&nodes, 3).children.is_empty());
        let all = flatten(&nodes);
        for child in [2, 4] {
            let parent = all
                .iter()
                .find(|node| node.children.iter().any(|node| node.object == Some(child)))
                .unwrap();
            assert!(parent.label.contains("引用有歧义"));
            assert_eq!(parent.object, None);
        }
        for child in [6, 8] {
            let parent = all
                .iter()
                .find(|node| node.children.iter().any(|node| node.object == Some(child)))
                .unwrap();
            assert!(parent.label.contains("引用对象缺失"));
            assert_eq!(parent.object, None);
        }
        assert_eq!(find(&nodes, 9).children[0].object, Some(10));
        assert_eq!(find(&nodes, 10).children[0].object, Some(11));
        assert_objects_and_keys(&nodes, objects.len());
    }

    #[test]
    fn loaded_structure_tracks_snapshot_and_missing_object_is_supplemented() {
        let session = StudySession::demo();
        let data = session.snapshot();
        let mut objects = session.rt_objects().to_vec();
        objects.push(object("RTSTRUCT", "not-current", ""));
        let nodes = display_tree(&objects, Some(&data));
        assert!(find(&nodes, 0).loaded_struct);
        assert!(!find(&nodes, 3).loaded_struct);
        assert!(!find(&nodes, 1).contains_loaded_struct());
        let without_snapshot = display_tree(&objects, None);
        assert!(!without_snapshot[0].contains_loaded_struct());
        let remaining = &objects[1..];
        let supplemented = display_tree(remaining, Some(&data));
        let all = flatten(&supplemented);
        let loaded: Vec<_> = all.iter().filter(|node| node.loaded_struct).collect();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].object, None);
        assert_eq!(loaded[0].key, "RTSTRUCT:demo.struct");
        assert_eq!(loaded[0].children[0].object, Some(0));
        assert!(!find(&supplemented, 0).contains_loaded_struct());
        assert_objects_and_keys(&supplemented, remaining.len());
        let empty = display_tree(&[], Some(&data));
        assert!(empty[0].contains_loaded_struct());
        assert_eq!(empty[0].children[0].object, None);
    }

    #[test]
    fn loaded_relationships_require_declared_exact_uid_matches() {
        let mut objects = vec![
            object("RTSTRUCT", "s.full", ""),
            object("RTPLAN", "p.full", "s.full"),
            object("RTDOSE", "d.full", "p.full"),
        ];
        assert!(loaded_relationship_warnings(&objects, "s.full", "p.full", "d.full").is_empty());
        assert!(loaded_relationship_warnings(&objects, "s.full", "", "").is_empty());
        assert_eq!(
            loaded_relationship_warnings(&objects, "s", "p.full", "d.full"),
            ["当前已加载 PLAN / STRUCT 组合与文件声明不一致"]
        );
        objects[2].ref_plan_uid = "p".into();
        assert_eq!(
            loaded_relationship_warnings(&objects, "s.full", "p.full", "d.full"),
            ["当前已加载 DOSE / PLAN 组合与文件声明不一致"]
        );
        objects[1].ref_struct_uid.clear();
        objects[2].ref_plan_uid.clear();
        let warnings = loaded_relationship_warnings(&objects, "s.full", "p.full", "d.full");
        assert_eq!(warnings.len(), 2);
        assert!(warnings[0].contains("未声明 STRUCT"));
        assert!(warnings[1].contains("未声明 PLAN"));
        for warning in warnings {
            assert_ne!(strings(Lang::En).text(warning), warning);
        }
    }

    #[test]
    fn loaded_relationships_do_not_resolve_missing_wrong_type_or_duplicate_objects() {
        let objects = vec![
            object("RTSTRUCT", "s", ""),
            object("RTPLAN", "p", "s"),
            object("RTDOSE", "d", "p"),
        ];
        for missing in 0..objects.len() {
            let mut incomplete = objects.clone();
            incomplete[missing].modality = "OTHER".into();
            let warnings = loaded_relationship_warnings(&incomplete, "s", "p", "d");
            assert!(!warnings.is_empty());
            assert!(warnings.iter().all(|warning| warning.contains("无法确认")));
        }
        let data = StudySession::demo().snapshot();
        let mut duplicates = vec![
            object("RTSTRUCT", &data.struct_uid, ""),
            object("RTPLAN", &data.plan_uid, &data.struct_uid),
            object("RTDOSE", &data.dose_uid, &data.plan_uid),
        ];
        duplicates.push(duplicates[1].clone());
        let warnings = loaded_relationship_warnings(
            &duplicates,
            &data.struct_uid,
            &data.plan_uid,
            &data.dose_uid,
        );
        assert_eq!(warnings.len(), 2);
        assert!(warnings.iter().all(|warning| warning.contains("UID 重复")));
        let nodes = display_tree(&duplicates, Some(&data));
        for index in [1, 3] {
            assert!(find(&nodes, index).label.contains("具体对象有歧义"));
            assert!(find(&nodes, index).label.contains("关联剂量数： 0"));
            assert!(!find(&nodes, index).label.contains("当前已加载"));
        }
        let mut typed = objects.clone();
        typed.push(object("RTDOSE", "p", "p"));
        assert!(loaded_relationship_warnings(&typed, "s", "p", "d").is_empty());
    }

    #[test]
    fn keys_are_stable_unique_and_labels_use_filename_fallback() {
        let mut objects = vec![
            object("RTSTRUCT", "same", ""),
            object("RTSTRUCT", "same", ""),
            object("RTSTRUCT", "same#object:0", ""),
            object("RTPLAN", "", ""),
            object("RTPLAN", "", ""),
            object("RTDOSE", "unique", ""),
        ];
        objects[5].label.clear();
        let nodes = display_tree(&objects, None);
        assert_eq!(find(&nodes, 5).label, "RTDOSE 剂量 fallback.dcm（未加载）");
        assert_objects_and_keys(&nodes, objects.len());
        let again = display_tree(&objects, None);
        assert_eq!(
            flatten(&nodes)
                .iter()
                .map(|node| &node.key)
                .collect::<Vec<_>>(),
            flatten(&again)
                .iter()
                .map(|node| &node.key)
                .collect::<Vec<_>>()
        );
        objects.reverse();
        let reordered = display_tree(&objects, None);
        assert_eq!(find(&nodes, 5).key, find(&reordered, 0).key);
        assert_objects_and_keys(&reordered, objects.len());
    }

    #[test]
    fn tree_model_caches_until_invalidated() {
        let model = TreeModel::new();
        let objects = vec![
            object("RTSTRUCT", "s1", ""),
            object("RTPLAN", "p1", "s1"),
            object("RTDOSE", "d1", "p1"),
        ];
        let first = model.nodes(&objects, None, Lang::Cn);
        let second = model.nodes(&objects, None, Lang::Cn);
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(model.build_count(), 1);
        model.invalidate();
        let third = model.nodes(&objects, None, Lang::Cn);
        assert_eq!(model.build_count(), 2);
        assert!(!Arc::ptr_eq(&first, &third));
    }

    #[test]
    fn related_objects_follow_declared_uid_chain() {
        let objects = vec![
            object("RTSTRUCT", "s1", ""),
            object("RTPLAN", "p1", "s1"),
            object("RTDOSE", "d1", "p1"),
            object("RTSTRUCT", "s2", ""),
        ];
        // RTPLAN p1：其引用的结构 s1 + 引用它的剂量 d1。
        assert_eq!(related_object_indices(&objects, 1), vec![0, 2]);
        // RTSTRUCT s1：直接引用的计划 p1 + p1 引用的剂量 d1。
        assert_eq!(related_object_indices(&objects, 0), vec![1, 2]);
        // RTDOSE d1：其引用的计划 p1 + p1 引用的结构 s1。
        assert_eq!(related_object_indices(&objects, 2), vec![1, 0]);
        // 无关联结构 s2：不连带。
        assert!(related_object_indices(&objects, 3).is_empty());
    }
}
