//! `ksemcheck.delegation_chains(laws, refs)` 와 `analysis.dominators`·`dominated_by`.
//!
//! 파이썬의 그래프 `g` 는 글의 set 이라 DFS 순서(따라서 결과 dict 의 순서)가 PYTHONHASHSEED 에 따라 바뀐다.
//! 직접 지배자는 유일하므로(Cooper-Harvey-Kennedy 반복은 어느 순서로 돌아도 같은 고정점) 사슬의 내용은 같다.
//! 이 판은 이웃을 정렬해 돌므로 dict 순서는 정렬된 DFS 의 역후위 순서다. 값은 열쇠로 찾아 쓰므로 순서는 결과에 닿지 않는다.

use indexmap::IndexMap;
use klaw_rec::text::{family_key, level_of};
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

pub struct LawBrief {
    pub id: String,
    pub name: Option<String>,
    pub kind: Option<String>,
    pub context: bool,
}

const ROOT: &str = "\u{0}ROOT";

/// 실제 법령 id 와 절대 겹치지 않는 뿌리 표지(제어 문자 U+0000 로 시작해 법령 id 가 될 수 없다, #760).
fn root() -> String {
    ROOT.to_string()
}

/// 위임 사슬에서 버려진 간선 보고 (#760)
#[derive(Debug, Default)]
pub struct ChainReport {
    /// 법령 목록에 없는 id 를 가리킨 인용(수준을 가를 수 없어 간선을 버렸다)
    pub unknown_ref_laws: BTreeSet<String>,
    /// 버린 간선 수
    pub dropped_edges: usize,
}

impl ChainReport {
    pub fn warn(&self) {
        if self.dropped_edges > 0 {
            let sample: Vec<String> = self.unknown_ref_laws.iter().take(10).cloned().collect();
            eprintln!(
                "klaw-sem: 위임 사슬에서 간선 {}개를 버렸습니다(법령 목록에 없는 id {}건{})",
                self.dropped_edges,
                self.unknown_ref_laws.len(),
                if sample.is_empty() { String::new() } else { format!(": {}", sample.join(", ")) }
            );
        }
    }
}

fn same_family(child_name: Option<&str>, parent_name: Option<&str>) -> bool {
    let (Some(cn), Some(pn)) = (child_name, parent_name) else {
        return false;
    };
    let cf = family_key(cn);
    !cf.is_empty() && cf == family_key(pn)
}

/// refs 는 (src, dst) 들 (dst 가 None/빈 글이면 None)
pub fn delegation_chains<I: IntoIterator<Item = (Option<String>, Option<String>)>>(laws: &[LawBrief], refs: I) -> Map<String, Value> {
    delegation_chains_with_report(laws, refs).0
}

/// 위임 사슬과 그 과정에서 버린 간선 보고를 함께 돌려준다 (#760).
pub fn delegation_chains_with_report<I: IntoIterator<Item = (Option<String>, Option<String>)>>(
    laws: &[LawBrief],
    refs: I,
) -> (Map<String, Value>, ChainReport) {
    let mut lv: IndexMap<&str, i64> = IndexMap::new();
    let mut names: HashMap<&str, Option<&str>> = HashMap::new();
    for l in laws {
        lv.insert(&l.id, level_of(l.kind.as_deref(), l.name.as_deref()));
        names.insert(&l.id, l.name.as_deref());
    }
    let root_s = root();
    let mut g: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut parents: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut edge_weight: HashMap<(String, String), usize> = HashMap::new();
    for (lid, v) in &lv {
        if *v <= 1 {
            g.entry(root_s.clone()).or_default().insert(lid.to_string());
        }
    }
    let mut report = ChainReport::default();
    for (a, b) in refs {
        let b = match b {
            Some(b) if !b.is_empty() => b,
            _ => continue,
        };
        if a.as_deref() == Some(b.as_str()) {
            continue;
        }
        let lb = match lv.get(b.as_str()) {
            Some(x) => *x,
            None => {
                report.unknown_ref_laws.insert(b.clone());
                report.dropped_edges += 1;
                continue;
            }
        };
        let la = match a.as_deref() {
            Some(a) => match lv.get(a) {
                Some(x) => *x,
                None => {
                    report.unknown_ref_laws.insert(a.to_string());
                    report.dropped_edges += 1;
                    continue;
                }
            },
            None => {
                report.dropped_edges += 1;
                continue;
            }
        };
        if lb < la {
            let a = a.unwrap();
            *edge_weight.entry((b.clone(), a.clone())).or_insert(0) += 1;
            parents.entry(a.clone()).or_default().insert(b.clone());
            g.entry(b).or_default().insert(a);
        }
    }
    let idom = dominators(&g, &root_s);
    // 다중 상위법령 인용으로 직접 지배자가 ROOT 로 붕괴한 하위법령(lv > 1)은
    // ROOT 도달 가능한 직계 상위법령 중 동일 법령군(근접 위계 우선)·인용 빈도·근접 위계·ID 순으로 주 상위법령을 선택해 위계 사슬을 보존한다 (#643).
    let eff_parent = |x: &str| -> &str {
        let p = idom[x].as_str();
        if p != root_s.as_str() || lv.get(x).copied().unwrap_or(0) <= 1 {
            return p;
        }
        let Some(cands) = parents.get(x) else {
            return p;
        };
        let x_name = names.get(x).copied().flatten();
        let best = cands
            .iter()
            .filter(|c| c.as_str() != root_s.as_str() && idom.contains_key(c.as_str()))
            .max_by(|a, b| {
                let sf_a = same_family(x_name, names.get(a.as_str()).copied().flatten());
                let sf_b = same_family(x_name, names.get(b.as_str()).copied().flatten());
                let lv_a = lv.get(a.as_str()).copied().unwrap_or(-1);
                let lv_b = lv.get(b.as_str()).copied().unwrap_or(-1);
                let fam_lv_a = if sf_a { lv_a } else { -1 };
                let fam_lv_b = if sf_b { lv_b } else { -1 };
                let w_a = edge_weight.get(&((*a).clone(), x.to_string())).copied().unwrap_or(0);
                let w_b = edge_weight.get(&((*b).clone(), x.to_string())).copied().unwrap_or(0);
                sf_a.cmp(&sf_b)
                    .then_with(|| fam_lv_a.cmp(&fam_lv_b))
                    .then_with(|| w_a.cmp(&w_b))
                    .then_with(|| lv_a.cmp(&lv_b))
                    .then_with(|| b.cmp(a))
            });
        best.map(|s| s.as_str()).unwrap_or(p)
    };
    let mut out = Map::new();
    for (v, _) in idom.iter() {
        if v.as_str() == root_s.as_str() {
            continue;
        }
        let mut chain = vec![];
        let mut seen: HashSet<&str> = HashSet::new();
        let mut x = v.as_str();
        loop {
            if !seen.insert(x) {
                break;
            }
            if x != root_s.as_str() {
                chain.push(match names.get(x) {
                    Some(Some(n)) => Value::String(n.to_string()),
                    Some(None) => Value::Null,
                    None => Value::String(x.to_string()),
                });
            }
            let p = eff_parent(x);
            if p == x || p == root_s.as_str() {
                break;
            }
            x = p;
        }
        chain.reverse();
        out.insert(v.clone(), Value::Array(chain));
    }
    // 뿌리에서 닿지 않는 법령은 빈 사슬(`[]`)로 남긴다: 열쇠가 없으면 "그런 법령이 없음"과 구분되지 않는다.
    // 이름을 넣지 않는 이유는 소비자(`klaw-rec law_ctx`)가 사슬의 존재로 `rooted` 를 세우기 때문이다(#760).
    for (id, _) in lv.iter() {
        if *id == root_s.as_str() || out.contains_key(*id) {
            continue;
        }
        out.insert((*id).to_string(), Value::Array(vec![]));
    }
    (out, report)
}

/// 직접 지배자 (역후위 순서로 넣은 표)
pub fn dominators(g: &HashMap<String, BTreeSet<String>>, entry: &str) -> IndexMap<String, String> {
    let empty = BTreeSet::new();
    let succ = |v: &str| g.get(v).unwrap_or(&empty);
    let mut order: Vec<String> = vec![];
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    seen.insert(entry.to_string());
    let mut stack: Vec<(String, std::collections::btree_set::Iter<String>)> = vec![(entry.to_string(), succ(entry).iter())];
    while let Some((_, it)) = stack.last_mut() {
        let mut next = None;
        for w in it.by_ref() {
            if !seen.contains(w) {
                next = Some(w.clone());
                break;
            }
        }
        match next {
            Some(w) => {
                seen.insert(w.clone());
                let it = succ(&w).iter();
                stack.push((w, it));
            }
            None => {
                let (u, _) = stack.pop().unwrap();
                order.push(u);
            }
        }
    }
    order.reverse();
    let num: HashMap<&str, usize> = order.iter().enumerate().map(|(i, v)| (v.as_str(), i)).collect();
    let mut preds: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, v) in order.iter().enumerate() {
        for w in succ(v) {
            if let Some(&j) = num.get(w.as_str()) {
                preds.entry(j).or_default().push(i);
            }
        }
    }
    let n = order.len();
    let mut idom: Vec<Option<usize>> = vec![None; n];
    if n > 0 {
        idom[0] = Some(0);
    }
    let meet = |idom: &Vec<Option<usize>>, mut a: usize, mut b: usize| {
        while a != b {
            while a > b {
                a = idom[a].unwrap();
            }
            while b > a {
                b = idom[b].unwrap();
            }
        }
        a
    };
    let mut changed = true;
    while changed {
        changed = false;
        for v in 1..n {
            let ps: Vec<usize> = preds.get(&v).map(|p| p.iter().copied().filter(|&p| idom[p].is_some()).collect()).unwrap_or_default();
            let mut new = ps[0];
            for &p in &ps[1..] {
                new = meet(&idom, p, new);
            }
            if idom[v] != Some(new) {
                idom[v] = Some(new);
                changed = true;
            }
        }
    }
    let mut out = IndexMap::new();
    for (i, v) in order.iter().enumerate() {
        if let Some(d) = idom[i] {
            out.insert(v.clone(), order[d].clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brief(id: &str, name: &str, kind: &str) -> LawBrief {
        LawBrief { id: id.into(), name: Some(name.into()), kind: Some(kind.into()), context: false }
    }

    /// #760: 센티넬과 같은 id(`ROOT`)인 법령은 결과에서 빠지고 사슬이 끊겼다.
    #[test]
    fn issue_760_law_with_sentinel_id_keeps_chain() {
        let laws = vec![brief("ROOT", "루트법", "법률"), brief("E1", "루트법 시행령", "대통령령")];
        let refs = vec![(Some("E1".to_string()), Some("ROOT".to_string()))];
        let chains = delegation_chains(&laws, refs);
        assert_eq!(chains.get("ROOT"), Some(&serde_json::json!(["루트법"])), "ROOT id 법령이 사라짐: {chains:?}");
        assert_eq!(
            chains.get("E1"),
            Some(&serde_json::json!(["루트법", "루트법 시행령"])),
            "ROOT id 법령을 인용한 사슬이 끊김: {chains:?}"
        );
    }

    /// #760: 도달할 수 없는 하위 법령은 결과에 아예 없어 호출부가 구분할 수 없었다.
    /// 빈 사슬로 남기고, 소비자가 `rooted` 로 세우지 않도록 이름은 넣지 않는다.
    #[test]
    fn issue_760_unreachable_law_still_present_with_empty_chain() {
        let laws = vec![brief("L1", "테스트법", "법률"), brief("O9", "고아 조례", "조례")];
        let chains = delegation_chains(&laws, Vec::new());
        assert_eq!(chains.get("O9"), Some(&serde_json::json!([])), "도달 불가 법령 누락: {chains:?}");
        assert_eq!(chains.get("L1"), Some(&serde_json::json!(["테스트법"])));
    }

    /// #760: 모르는 src/dst 간선은 수준 비교를 통과하지 못해 보고 없이 사라졌다.
    #[test]
    fn issue_760_unknown_ref_laws_reported() {
        let laws = vec![brief("L1", "테스트법", "법률")];
        let refs = vec![(Some("X1".to_string()), Some("L1".to_string()))];
        let (_chains, rep) = delegation_chains_with_report(&laws, refs);
        assert_eq!(rep.unknown_ref_laws.len(), 1, "모르는 법령 id 가 보고되지 않음: {rep:?}");
        assert!(rep.unknown_ref_laws.contains("X1"));
        assert_eq!(rep.dropped_edges, 1);
    }

    #[test]
    fn diamond() {
        let mut g: HashMap<String, BTreeSet<String>> = HashMap::new();
        for (a, b) in [("R", "a"), ("R", "b"), ("a", "c"), ("b", "c"), ("c", "d")] {
            g.entry(a.into()).or_default().insert(b.into());
        }
        let d = dominators(&g, "R");
        assert_eq!(d["c"], "R");
        assert_eq!(d["d"], "c");
        assert_eq!(d["a"], "R");
    }

    #[test]
    fn issue_643_multi_parent_delegation_chains_preserve_hierarchy() {
        let brief = |id: &str, name: &str, kind: &str| LawBrief {
            id: id.into(),
            name: Some(name.into()),
            kind: Some(kind.into()),
            context: false,
        };
        let laws = vec![
            brief("L1", "테스트법", "법률"),
            brief("L2", "민법", "법률"),
            brief("E1", "테스트법 시행령", "대통령령"),
            brief("R1", "테스트법 시행규칙", "부령"),
            brief("L3", "건축법", "법률"),
            brief("L4", "지방자치법", "법률"),
            brief("O1", "서울특별시 건축 조례", "조례"),
        ];
        let edge = |a: &str, b: &str| (Some(a.to_string()), Some(b.to_string()));
        let refs = vec![
            // E1 이 모법(L1) 1회 + 일반법(L2) 3회 인용 -> 명칭 계보 우선으로 ["테스트법", "테스트법 시행령"]
            edge("E1", "L1"),
            edge("E1", "L2"),
            edge("E1", "L2"),
            edge("E1", "L2"),
            // R1 이 E1 과 L1 을 모두 인용 -> ["테스트법", "테스트법 시행령", "테스트법 시행규칙"]
            edge("R1", "E1"),
            edge("R1", "L1"),
            // O1 이 L3 3회 + L4 1회 인용 -> 인용 빈도 우선으로 ["건축법", "서울특별시 건축 조례"]
            edge("O1", "L3"),
            edge("O1", "L3"),
            edge("O1", "L3"),
            edge("O1", "L4"),
        ];
        let chains = delegation_chains(&laws, refs);
        assert_eq!(
            chains.get("E1"),
            Some(&serde_json::json!(["테스트법", "테스트법 시행령"])),
            "다중 부모 시행령의 상위 법률 사슬이 소실됨: {:?}",
            chains.get("E1")
        );
        assert_eq!(
            chains.get("R1"),
            Some(&serde_json::json!(["테스트법", "테스트법 시행령", "테스트법 시행규칙"])),
            "시행규칙 전체 위계 사슬 복원 실패: {:?}",
            chains.get("R1")
        );
        assert_eq!(
            chains.get("O1"),
            Some(&serde_json::json!(["건축법", "서울특별시 건축 조례"])),
            "다중 부모 조례의 주 상위 법률 사슬 복원 실패: {:?}",
            chains.get("O1")
        );
    }
}
