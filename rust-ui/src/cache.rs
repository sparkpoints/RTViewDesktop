//! 按调用方给出的负载字节数计费的 LRU 缓存，值可以是 Arc。
//! 不使用 GPUI；键与 LRU 顺序一一对应，重复 get 不积累历史节点。
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

#[derive(Debug)]
struct Entry<V> {
    value: V,
    bytes: usize,
}

#[derive(Debug)]
pub struct ByteCache<K: Eq + Hash + Clone, V> {
    limit: usize,
    used_bytes: usize,
    entries: HashMap<K, Entry<V>>,
    /// 队首最旧，队尾最近；每个现存键恰好出现一次。
    order: VecDeque<K>,
}

impl<K: Eq + Hash + Clone, V> ByteCache<K, V> {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            used_bytes: 0,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// 命中会提升到 MRU，因此需要 &mut self；返回原值引用，不克隆 V。
    pub fn get(&mut self, key: &K) -> Option<&V> {
        if !self.entries.contains_key(key) {
            return None;
        }
        self.remove_order(key);
        self.order.push_back(key.clone());
        self.entries.get(key).map(|entry| &entry.value)
    }

    /// 同键替换先移除旧值。超预算的新值不缓存，也不保留同键旧数据。
    /// limit=0 禁用缓存，即使单项声称 bytes=0 也不缓存。
    /// 只统计传入的负载字节数，不计算 HashMap/键/Arc 本身的元数据开销。
    /// 返回值是本次被替换或淘汰、已不再由缓存持有的值。
    pub fn insert(&mut self, key: K, value: V, bytes: usize) -> Vec<V> {
        let mut retired = Vec::new();
        if let Some(old) = self.entries.remove(&key) {
            self.used_bytes -= old.bytes;
            self.remove_order(&key);
            retired.push(old.value);
        }
        if self.limit == 0 || bytes > self.limit {
            return retired;
        }
        // 不计算 used+bytes，避免 usize 极值时加法溢出。
        while self.used_bytes > self.limit - bytes {
            let Some(old_key) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.entries.remove(&old_key) {
                self.used_bytes -= old.bytes;
                retired.push(old.value);
            }
        }
        self.used_bytes += bytes;
        self.order.push_back(key.clone());
        self.entries.insert(key, Entry { value, bytes });
        retired
    }

    /// 清空并返回原先持有的值，供调用方在安全阶段释放外部资源。
    pub fn clear(&mut self) -> Vec<V> {
        let cleared = std::mem::take(&mut self.entries)
            .into_values()
            .map(|entry| entry.value)
            .collect();
        self.order.clear();
        self.used_bytes = 0;
        cleared
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    fn remove_order(&mut self, key: &K) {
        if let Some(index) = self.order.iter().position(|candidate| candidate == key) {
            self.order.remove(index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn budget_evicts_least_recently_used_and_get_promotes() {
        let mut cache = ByteCache::new(10);
        cache.insert("a", 1, 4);
        cache.insert("b", 2, 4);
        assert_eq!(cache.get(&"a"), Some(&1));
        cache.insert("c", 3, 4);
        assert_eq!(cache.get(&"b"), None);
        assert_eq!(cache.get(&"a"), Some(&1));
        assert_eq!(cache.get(&"c"), Some(&3));
        assert_eq!((cache.len(), cache.used_bytes()), (2, 8));
    }

    #[test]
    fn replacing_changes_accounting_and_recency() {
        let mut cache = ByteCache::new(10);
        cache.insert("a", 1, 4);
        cache.insert("b", 2, 4);
        cache.insert("a", 9, 6);
        assert_eq!((cache.len(), cache.used_bytes()), (2, 10));
        cache.insert("c", 3, 4);
        assert_eq!(cache.get(&"b"), None);
        assert_eq!(cache.get(&"a"), Some(&9));
        assert_eq!(cache.used_bytes(), 10);
        cache.insert("a", 8, 1);
        assert_eq!(cache.used_bytes(), 5);
        assert_eq!(cache.get(&"a"), Some(&8));
    }

    #[test]
    fn oversized_replacement_does_not_keep_stale_data_or_evict_unrelated_keys() {
        let mut cache = ByteCache::new(10);
        cache.insert("a", 1, 4);
        cache.insert("b", 2, 4);
        cache.insert("a", 9, 11);
        assert_eq!(cache.get(&"a"), None);
        assert_eq!(cache.get(&"b"), Some(&2));
        assert_eq!((cache.len(), cache.used_bytes()), (1, 4));
        cache.insert("huge", 0, usize::MAX);
        assert_eq!((cache.len(), cache.used_bytes()), (1, 4));
    }

    #[test]
    fn zero_limit_disables_cache_zero_cost_entries_work_when_enabled() {
        let mut disabled = ByteCache::new(0);
        disabled.insert("a", 1, 0);
        disabled.insert("b", 2, 1);
        assert!(disabled.is_empty());
        assert_eq!(disabled.used_bytes(), 0);
        let mut cache = ByteCache::new(1);
        cache.insert("a", 1, 0);
        cache.insert("b", 2, 1);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.used_bytes(), 1);
        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.used_bytes(), 0);
    }

    #[test]
    fn exact_limit_and_usize_max_do_not_overflow() {
        let mut cache = ByteCache::new(usize::MAX);
        cache.insert("a", 1, usize::MAX - 1);
        cache.insert("b", 2, 2);
        assert_eq!(cache.get(&"a"), None);
        assert_eq!(cache.used_bytes(), 2);
        cache.insert("c", 3, usize::MAX);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.used_bytes(), usize::MAX);
    }

    #[test]
    fn retired_values_are_reported_for_replacement_eviction_and_clear() {
        let mut cache = ByteCache::new(2);
        assert!(cache.insert("a", 1, 1).is_empty());
        assert_eq!(cache.insert("a", 2, 1), vec![1]);
        assert!(cache.insert("b", 3, 1).is_empty());
        assert_eq!(cache.insert("c", 4, 1), vec![2]);
        let mut cleared = cache.clear();
        cleared.sort();
        assert_eq!(cleared, vec![3, 4]);
        assert!(cache.is_empty());
        assert!(cache.clear().is_empty());
        // 超预算直接丢弃的新值从未进入缓存，不应报告为退役。
        let mut limited = ByteCache::new(1);
        assert!(limited.insert("a", 1, 5).is_empty());
    }

    #[test]
    fn repeated_get_keeps_order_bounded_and_arc_value_is_not_cloned() {
        let value = Arc::new(vec![1, 2, 3]);
        let mut cache = ByteCache::new(100);
        cache.insert("a", value.clone(), 3);
        for _ in 0..100 {
            assert_eq!(cache.get(&"a").unwrap().as_slice(), &[1, 2, 3]);
        }
        assert_eq!(cache.order.len(), 1);
        assert_eq!(Arc::strong_count(&value), 2);
        cache.clear();
        assert_eq!(Arc::strong_count(&value), 1);
    }
}
