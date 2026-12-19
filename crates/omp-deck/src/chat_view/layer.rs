//! TSP picker patches and the toast ring.

use std::collections::HashMap;
use std::time::Instant;

use serde_json::Value;

use super::{ctx::Toast, snap::SNode, text};

/// Toasts kept on screen at once (the document's ring holds as many).
const TOAST_MAX: usize = 8;

/// The ring's record as a shown toast.
pub fn toast_of(r: &deck_tsp::document::ToastRecord) -> Toast {
    Toast {
        seq: r.seq,
        text: text::clean(&r.text).into(),
        sub: r.sub.as_deref().map(|s| text::clean(s).into()),
        at: r.at,
        ttl: r.ttl,
    }
}

/// Adds the ring's toasts that are not shown yet (by `seq`) and drops the expired ones. The ring
/// is the only source: omp deletes a toast's node the frame after adding it, so the tree never
/// shows one for its time to live.
pub fn merge_toasts(shown: &mut Vec<Toast>, ring: impl IntoIterator<Item = Toast>, now: Instant) {
    shown.retain(|t| now < t.at + t.ttl);
    for t in ring {
        if now < t.at + t.ttl && !shown.iter().any(|s| s.seq == t.seq) {
            shown.push(t);
        }
    }
    shown.sort_by_key(|t| t.seq);
    if shown.len() > TOAST_MAX {
        shown.drain(..shown.len() - TOAST_MAX);
    }
}

/// The items of a picker after omp's `itemsAdd`/`itemsDel` patches.
#[derive(Default)]
pub struct PickerItems {
    gen_: u64,
    base: u64,
    add: u64,
    del: u64,
    pub items: Vec<Value>,
}

fn hash_value(v: Option<&Value>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let Some(v) = v {
        v.to_string().hash(&mut h);
    }
    h.finish()
}

fn item_id(v: &Value) -> Option<&str> {
    v.get("id").and_then(Value::as_str)
}

/// Brings the cached item list of picker `n` up to date.
pub fn refresh_items(cache: &mut HashMap<String, PickerItems>, n: &SNode) {
    let e = cache.entry(n.id.clone()).or_default();
    if e.gen_ == n.gen_ && e.gen_ != 0 {
        return;
    }
    e.gen_ = n.gen_;
    let (base, add, del) = (
        hash_value(n.get("items")),
        hash_value(n.get("itemsAdd")),
        hash_value(n.get("itemsDel")),
    );
    if base != e.base {
        e.base = base;
        e.items = n.arr("items").to_vec();
    }
    if add != e.add {
        e.add = add;
        for it in n.arr("itemsAdd") {
            match item_id(it).and_then(|id| e.items.iter().position(|x| item_id(x) == Some(id))) {
                Some(i) => e.items[i] = it.clone(),
                None => e.items.push(it.clone()),
            }
        }
    }
    if del != e.del {
        e.del = del;
        let dels: Vec<&str> = n.arr("itemsDel").iter().filter_map(Value::as_str).collect();
        e.items
            .retain(|x| item_id(x).is_none_or(|id| !dels.contains(&id)));
    }
}

/// One row of a picker in display order: a group header or an item.
#[derive(Debug, PartialEq)]
pub enum Entry<'a> {
    Group { label: &'a str, count: Option<u64> },
    Item(&'a Value),
}

/// Items in `order` (group headers and item ids), else in sent order.
pub fn ordered<'a>(items: &'a [Value], order: &'a [Value]) -> Vec<Entry<'a>> {
    if order.is_empty() {
        return items.iter().map(Entry::Item).collect();
    }
    let by_id: HashMap<&str, &Value> = items
        .iter()
        .filter_map(|i| Some((item_id(i)?, i)))
        .collect();
    order
        .iter()
        .filter_map(|o| match o {
            Value::String(id) => by_id.get(id.as_str()).map(|v| Entry::Item(v)),
            Value::Object(m) => Some(Entry::Group {
                label: m
                    .get("label")
                    .or_else(|| m.get("group"))
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                count: m.get("count").and_then(Value::as_u64),
            }),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;

    #[test]
    fn picker_order_interleaves_group_headers_and_skips_unknown_ids() {
        let items = vec![
            json!({"id": "a/x"}),
            json!({"id": "a/y"}),
            json!({"id": "b/z"}),
        ];
        let order = vec![
            json!({"group": "a", "label": "Anthropic", "count": 2}),
            json!("a/x"),
            json!("a/y"),
            json!("gone"),
            json!({"group": "b", "label": "Other"}),
            json!("b/z"),
        ];
        let e = ordered(&items, &order);
        assert_eq!(e.len(), 5);
        assert_eq!(
            e[0],
            Entry::Group {
                label: "Anthropic",
                count: Some(2)
            }
        );
        assert_eq!(e[1], Entry::Item(&items[0]));
        assert_eq!(
            e[3],
            Entry::Group {
                label: "Other",
                count: None
            }
        );
        assert_eq!(ordered(&items, &[]).len(), 3);
    }

    fn toast(seq: u64, at: Instant, ms: u64) -> Toast {
        Toast {
            seq,
            text: format!("t{seq}").into(),
            sub: None,
            at,
            ttl: Duration::from_millis(ms),
        }
    }

    #[test]
    fn the_ring_is_merged_by_seq_so_a_repeat_read_never_doubles_a_toast() {
        let t0 = Instant::now();
        let mut shown = Vec::new();
        merge_toasts(&mut shown, [toast(1, t0, 2400), toast(2, t0, 2400)], t0);
        // The next sync reads the same ring, plus a new toast.
        let later = t0 + Duration::from_millis(100);
        merge_toasts(
            &mut shown,
            [
                toast(1, t0, 2400),
                toast(2, t0, 2400),
                toast(3, later, 2400),
            ],
            later,
        );
        assert_eq!(shown.iter().map(|t| t.seq).collect::<Vec<_>>(), [1, 2, 3]);
        // A toast the ring no longer has (omp deleted its node) still shows until it expires.
        let mid = t0 + Duration::from_millis(2000);
        merge_toasts(&mut shown, [toast(3, later, 2400)], mid);
        assert_eq!(shown.iter().map(|t| t.seq).collect::<Vec<_>>(), [1, 2, 3]);
        let end = t0 + Duration::from_millis(2450);
        merge_toasts(&mut shown, [], end);
        assert_eq!(shown.iter().map(|t| t.seq).collect::<Vec<_>>(), [3]);
        // Expired entries of the ring are not adopted, and the stack is capped.
        let mut shown = Vec::new();
        let ring: Vec<Toast> = (0..12).map(|s| toast(s, t0, 60_000)).collect();
        merge_toasts(&mut shown, ring, t0);
        assert_eq!(shown.len(), TOAST_MAX);
        assert_eq!(shown[0].seq, 4, "the oldest give way");
        let mut shown = Vec::new();
        merge_toasts(&mut shown, [toast(9, t0, 100)], t0 + Duration::from_secs(1));
        assert!(shown.is_empty());
    }
}
