//! ksemcheck.group_conflicts 포팅. 충돌 후보마다 옆 기록 한 줄만 받아, 그룹마다 건수·등급·항 쌍과
//! 대표·첫 후보의 옆 기록 자리(파일, 오프셋)만 쥔다. 표시 문자열은 쓸 때 옆 기록을 다시 읽어 만든다.
use crate::py::{arr, dumps, js, Obj};
use crate::rec::label_art;
use serde_json::Value;
use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};
use std::io::Write;

const GROUP_SCHEMA: u32 = 2;
const GRADES: [&str; 4] = ["A", "B", "C", "M"];

fn grade_order(g: &str) -> u8 {
    match g {
        "A" => 0,
        "B" => 1,
        "C" => 2,
        "M" => 3,
        _ => panic!("알 수 없는 등급 {g:?}"),
    }
}

/// 옆 기록 한 줄의 자리: (파일 번호, 오프셋, 길이)
pub type Loc = (u32, u64, u32);

struct G {
    sk: u32,       // (scope, kind) 이름표 번호
    x_first: bool, // 첫 후보에서 x 가 a 쪽인가
    first_loc: Loc,
    members: u64,
    grades: Vec<(u8, u64)>,
    rd: u64,
    rt: u64,
    paras: BTreeSet<(i128, i128)>,
    rep_rank: (u8, bool, bool),
    rep_pp: (i128, i128),
    rep_loc: Loc,
    rep_flip: bool, // 대표 후보의 a 쪽이 y 인가 (rep.a 를 x 쪽으로 맞추기 위함, #758)
    x_name: String,
    y_name: String,
    first: usize,
}

#[derive(Default)]
pub struct Grouper {
    groups: Vec<G>,
    index: HashMap<(String, i128, String, i128, String, String), u32>,
    group_of: Vec<u32>,
    counts: Vec<((String, String, String), u64)>,
    sk_names: Vec<(String, String)>,
    sk_index: HashMap<(String, String), u32>,
    // 법령 ID 와 이름의 대응은 그룹을 넘어 전역으로 같아야 한다 (#886).
    law_names: HashMap<String, String>,
}

fn int(v: &Value) -> i128 {
    v.as_number()
        .map(|n| n.to_string())
        .and_then(|s| s.parse().ok())
        .expect("정수")
}

pub fn parse_side(line: &[u8]) -> Vec<Value> {
    let a = match serde_json::from_slice::<Value>(line).expect("옆 기록") {
        Value::Array(a) => a,
        _ => panic!("옆 기록이 배열이 아니다"),
    };
    // 옆 기록은 [a 네 칸, b 네 칸, kind, scope, grade, rd, rt, brief a, brief b] 의 15 원소다.
    // 길이를 add 시점에 확인해 통계·그룹 반영 뒤 늦은 패닉이나 초과 원소 침묵 무시를 막는다 (#886).
    assert_eq!(a.len(), 15, "옆 기록 배열 길이가 15 가 아니다: {}", a.len());
    a
}

impl Grouper {
    fn note_law(&mut self, id: &str, name: &str) {
        match self.law_names.entry(id.to_string()) {
            Entry::Occupied(e) => {
                if e.get() != name {
                    panic!(
                        "같은 법령 ID {id:?} 에 서로 다른 이름이 나온다: {:?} 대 {:?}",
                        e.get(),
                        name
                    );
                }
            }
            Entry::Vacant(e) => {
                e.insert(name.to_string());
            }
        }
    }

    pub fn add(&mut self, line: &[u8], loc: Loc) {
        let a = parse_side(line);
        let law = |o: usize| a[o].as_str().expect("법령 ID 가 문자열이 아니다");
        let name = |o: usize| a[o + 2].as_str().expect("법령 이름이 문자열이 아니다");
        let (la, aa, pa) = (law(0), int(&a[1]), int(&a[3]));
        let (lb, ab, pb) = (law(4), int(&a[5]), int(&a[7]));
        let (name_a, name_b) = (name(0), name(4));
        self.note_law(la, name_a);
        self.note_law(lb, name_b);
        let kind = a[8].as_str().unwrap();
        let scope = a[9].as_str().unwrap();
        let grade = a[10].as_str().unwrap();
        let rd = a[11].as_bool().unwrap();
        let rt = a[12].as_bool().unwrap();
        let i = self.group_of.len();
        // 통계 열쇠는 튜플로 센다. 표시 문자열의 '/' 충돌은 counts_json 에서 이스케이프한다 (#758)
        let ck = (grade.to_string(), kind.to_string(), scope.to_string());
        match self.counts.iter_mut().find(|c| c.0 == ck) {
            Some(c) => c.1 += 1,
            None => self.counts.push((ck, 1)),
        }
        let o = (la, aa).cmp(&(lb, ab)) as i8;
        let ((xl, xa), (yl, ya)) = if o <= 0 {
            ((la, aa), (lb, ab))
        } else {
            ((lb, ab), (la, aa))
        };
        let (x_name, y_name) = if o <= 0 {
            (name_a, name_b)
        } else {
            (name_b, name_a)
        };
        let key = (
            xl.to_string(),
            xa,
            yl.to_string(),
            ya,
            kind.to_string(),
            scope.to_string(),
        );
        let gi = match self.index.get(&key) {
            Some(&g) => g as usize,
            None => {
                let skk = (scope.to_string(), kind.to_string());
                let sk = match self.sk_index.get(&skk) {
                    Some(&s) => s,
                    None => {
                        self.sk_names.push(skk.clone());
                        let s = (self.sk_names.len() - 1) as u32;
                        self.sk_index.insert(skk, s);
                        s
                    }
                };
                self.groups.push(G {
                    sk,
                    x_first: o <= 0,
                    first_loc: loc,
                    members: 0,
                    grades: Vec::new(),
                    rd: 0,
                    rt: 0,
                    paras: BTreeSet::new(),
                    rep_rank: (u8::MAX, true, true),
                    rep_pp: (0, 0),
                    rep_loc: loc,
                    rep_flip: false,
                    x_name: x_name.to_string(),
                    y_name: y_name.to_string(),
                    first: i,
                });
                self.index.insert(key, (self.groups.len() - 1) as u32);
                self.groups.len() - 1
            }
        };
        let pp = if o < 0 {
            (pa, pb)
        } else if o > 0 {
            (pb, pa)
        } else {
            (pa.min(pb), pa.max(pb))
        };
        let g = &mut self.groups[gi];
        // 같은 법령 ID 의 이름이 후보마다 다르면 첫 후보 이름으로 침묵하지 않고 드러낸다 (#758)
        if g.members > 0 && (g.x_name != x_name || g.y_name != y_name) {
            panic!(
                "같은 법령 ID 의 이름이 후보마다 다르다: {:?}/{:?} 대 {:?}/{:?}",
                g.x_name, g.y_name, x_name, y_name
            );
        }
        let go = grade_order(grade);
        let rank = (go, rd, rt);
        if g.members == 0 || rank < g.rep_rank {
            g.rep_rank = rank;
            g.rep_pp = pp;
            g.rep_loc = loc;
            g.rep_flip = o > 0;
        }
        g.members += 1;
        g.paras.insert(pp);
        match g.grades.iter_mut().find(|e| e.0 == go) {
            Some(e) => e.1 += 1,
            None => g.grades.push((go, 1)),
        }
        g.rd += rd as u64;
        g.rt += rt as u64;
        self.group_of.push(gi as u32);
    }

    /// conflict_groups.jsonl 을 정렬 순서로 쓰고, 후보마다 pair_group 번호를 돌려준다.
    /// read(loc) 는 옆 기록 한 줄을 다시 읽는다.
    pub fn finish<W: Write>(&self, w: &mut W, read: &dyn Fn(Loc) -> Vec<u8>) -> (usize, Vec<u32>) {
        let mut order: Vec<usize> = (0..self.groups.len()).collect();
        order.sort_by_key(|&k| {
            let g = &self.groups[k];
            (g.rep_rank.0, std::cmp::Reverse(g.members), g.first)
        });
        let mut num = vec![0u32; self.groups.len()];
        for (n, &k) in order.iter().enumerate() {
            num[k] = n as u32;
            let g = &self.groups[k];
            let (scope, kind) = &self.sk_names[g.sk as usize];
            let first = parse_side(&read(g.first_loc));
            let side_obj = |o: usize| {
                Obj::new()
                    .raw("law", &dumps(&first[o + 2]))
                    .s("law_id", first[o].as_str().unwrap())
                    .s("art", &label_art(int(&first[o + 1])))
                    .end()
            };
            let (x, y) = if g.x_first {
                (side_obj(0), side_obj(4))
            } else {
                (side_obj(4), side_obj(0))
            };
            let rep_side = parse_side(&read(g.rep_loc));
            let mut grade_list = g.grades.clone();
            grade_list.sort_by_key(|e| e.0);
            let grades = format!(
                "{{{}}}",
                grade_list
                    .iter()
                    .map(|(k, v)| format!("{}: {}", js(GRADES[*k as usize]), v))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            let paras = arr(g.paras.iter().map(|(a, b)| format!("[{a}, {b}]")));
            // rep.a 는 x 쪽, rep.b 는 y 쪽 요약이다. 대표 후보 순서가 뒤집혔으면 맞바꾼다 (#758)
            let (rep_a, rep_b) = if g.rep_flip {
                (&rep_side[14], &rep_side[13])
            } else {
                (&rep_side[13], &rep_side[14])
            };
            let rep = Obj::new()
                .raw("a", &dumps(rep_a))
                .raw("b", &dumps(rep_b))
                .raw("para_pair", &format!("[{}, {}]", g.rep_pp.0, g.rep_pp.1))
                .end();
            let line = Obj::new()
                .n("pair_group", n)
                .n("schema", GROUP_SCHEMA)
                .s("scope", scope)
                .s("kind", kind)
                .raw("x", &x)
                .raw("y", &y)
                .raw("grades", &grades)
                .n("reading_dependent_count", g.rd)
                .n("readings_truncated_count", g.rt)
                .raw("para_pairs", &paras)
                .s("grade", GRADES[g.rep_rank.0 as usize])
                .n("members", g.members)
                .raw("rep", &rep)
                .b("rep_covers_all", g.paras.len() == 1)
                .end();
            writeln!(w, "{line}").unwrap();
        }
        (
            self.groups.len(),
            self.group_of.iter().map(|&g| num[g as usize]).collect(),
        )
    }

    pub fn counts_json(&self) -> String {
        // 표시 열쇠 "등급/종류/범위" 의 종류·범위 안 '/' 와 '\\' 는 이스케이프해 서로 다른 쌍이 합쳐지지 않게 한다 (#758)
        let esc = |s: &str| s.replace('\\', "\\\\").replace('/', "\\/");
        format!(
            "{{{}}}",
            self.counts
                .iter()
                .map(|((g, k, s), v)| format!(
                    "{}: {}",
                    js(&format!("{g}/{}/{}", esc(k), esc(s))),
                    v
                ))
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_record_must_have_exactly_fifteen_fields() {
        let ok = serde_json::to_vec(&serde_json::json!([
            "L1",
            1000,
            "가법",
            1,
            "L2",
            2000,
            "나법",
            1,
            "의무-금지",
            "같은 위계",
            "C",
            false,
            false,
            {},
            {}
        ]))
        .unwrap();
        assert_eq!(parse_side(&ok).len(), 15);
        for n in [13usize, 16] {
            let arr: Vec<serde_json::Value> = (0..n).map(|_| serde_json::json!(0)).collect();
            let line = serde_json::to_vec(&arr).unwrap();
            let r = std::panic::catch_unwind(|| parse_side(&line));
            assert!(r.is_err(), "{n} 원소 옆 기록은 거부돼야 한다");
        }
    }
}
