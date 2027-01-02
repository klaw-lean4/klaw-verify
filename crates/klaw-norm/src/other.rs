//! check_qty_shard, check_def_shard, check_dl_shard 포팅.
use crate::difflib::Sm;
use crate::py::{arr, dumps, pyre, Obj};
use crate::rec::{bool_field, dumps_get, field, i, int_of, item_of, ksem_label, s};
use crate::shard::{Grouped, Kind};
use num_bigint::BigInt;
type BigRational = num_rational::Ratio<BigInt>;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::sync::OnceLock;

struct Rx {
    scoped: Regex,
    body: Regex,
    norm_def: Regex,
}

fn rx() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| Rx {
        scoped: pyre(r"^\s*(?:이|그)\s?경우|불구하고|준용되는|준용하는"),
        body: pyre(r"([가-힣·ㆍ]{2,}(?:위원회|심의회|협의회|심의위원회|조정위원회))"),
        norm_def: pyre(r"(?:을|를|의|및|또는|·|,|\.)"),
    })
}

fn big(v: &Value) -> BigInt {
    // 참거짓을 정수로 접지 않는다 (#886).
    match v {
        Value::Number(n) => n
            .to_string()
            .parse::<BigInt>()
            .unwrap_or_else(|_| panic!("정수가 아니다: {n}")),
        x => panic!("정수가 아니다: {x}"),
    }
}

/// frac(x) = Fraction(x[0], x[1])
fn frac(v: &Value) -> Option<BigRational> {
    match v {
        Value::Null => None,
        Value::Array(a) => {
            assert_eq!(a.len(), 2, "구간 끝의 길이가 2 가 아니다: {v}");
            let den = big(&a[1]);
            assert!(den != BigInt::from(0), "구간 끝 분모가 0 이다: {v}");
            Some(BigRational::new(big(&a[0]), den))
        }
        x => panic!("구간 끝이 [분자, 분모] 가 아니다: {x}"),
    }
}

struct Q {
    v: Value,
    full: String,
    fam: String,
    law: String,
    level: i128,
    art_num: i128,
    para_num: i128,
    item_num: i128,
    conds: String,
    modal: Option<String>,
    subj: String,
    act: String,
    qqual: String,
    defin: bool,
    anaph: bool,
    scoped: bool,
    readings_one: bool,
    lo: BigRational,
    hi: Option<BigRational>,
    lo_o: bool,
    hi_o: bool,
    ext: bool,
}

impl Q {
    fn new(v: Value) -> Q {
        let r = rx();
        // 호(item)도 위치의 일부다. 검증만 하고 버리면 같은 항의 다른 호끼리
        // 수량 충돌이 같은 위치 건너뜀에 묻힌다 (#23).
        let item_num = item_of(&v);
        Q {
            full: dumps(&v),
            fam: s(&v, "fam").to_string(),
            // 법령·조·항 타입을 레코드 생성 시점에 검증한다. 문자열·참거짓 혼동이 같은 위치 건너뜀을 우회하지 않게 한다 (#886).
            law: s(&v, "law").to_string(),
            // 생산자 `klaw-rec/src/rec.rs:1745` 가 규범·수치 레코드에 `level` 을 항상 방출한다.
            // 누락·비정수는 `Norm` 파싱(norm.rs)과 같은 엄격 타이핑 계약 위반으로 즉시 panic 한다.
            // 0 으로 접으면 조례(level>=5)가 국가법령으로 오분류되어 지자체 간 가드가 풀린다.
            level: i(&v, "level"),
            art_num: {
                let a = i(&v, "art");
                assert!(a >= 0, "art 가 음수다: {a}");
                a
            },
            para_num: {
                let p = i(&v, "para");
                assert!(p >= 0, "para 가 음수다: {p}");
                p
            },
            item_num,
            conds: dumps_get(&v, "conds", "[]"),
            modal: match field(&v, "mod") {
                Value::Null => None,
                Value::String(m) => {
                    assert!(!m.is_empty(), "mod 가 비어 있다");
                    Some(m.clone())
                }
                x => panic!("mod 가 문자열 또는 null 이 아니다: {x}"),
            },
            subj: s(&v, "subj").to_string(),
            act: s(&v, "act").to_string(),
            qqual: dumps_get(&v, "qqual", "null"),
            defin: bool_field(&v, "defin"),
            anaph: bool_field(&v, "anaph"),
            scoped: r.scoped.is_match(s(&v, "text")),
            readings_one: {
                let rd = int_of(field(&v, "readings"), "readings");
                assert!(rd >= 1, "readings 가 1 이상이 아니다: {rd}");
                rd == 1
            },
            lo: frac(field(&v, "lo")).expect("lo 가 None"),
            hi: frac(field(&v, "hi")),
            lo_o: bool_field(&v, "lo_open"),
            hi_o: bool_field(&v, "hi_open"),
            ext: bool_field(&v, "ext"),
            v,
        }
    }
}

fn hangul_count(s: &str) -> usize {
    s.chars().filter(|c| ('가'..='힣').contains(c)).count()
}

fn last_seg(s: &str) -> &str {
    s.rsplit('/').next().unwrap_or(s)
}

pub fn check_qty_shard<W: Write>(path: &str, out: &mut W) -> u64 {
    let g = Grouped::open(path, Kind::Qty);
    let r = rx();
    let mut n_out = 0;
    for gi in 0..g.groups.len() {
        let vs = g.read(gi);
        let key = (
            dumps(field(&vs[0], "fam")),
            dumps(field(&vs[0], "subj")),
            dumps(field(&vs[0], "act")),
            dumps(field(&vs[0], "kind")),
        );
        // 같은 구간이라도 법령·조건·한정어·양상·문맥 플래그가 다르면 별도 대표로 유지한다 (#552)
        // 대표 중복 제거 열쇠는 구조화 튜플이며 조·항을 포함한다 (#758).
        // 같은 구간의 다른 조가 먼저 나온 조의 대표에 흡수되지 않는다.
        let mut seen: HashMap<Vec<String>, usize> = HashMap::new();
        let mut reps: Vec<Q> = Vec::new();
        for v in vs {
            let q = Q::new(v);
            // 구간 끝은 약분한 유리수 값으로 정규화한다: [2,2] 와 [1,1] 은 같은 끝이다.
            // 상한이 없을 때는 열림 표지가 의미 없으므로 열쇠에서 뺀다 (#886).
            let lo_s = format!("{}/{}", q.lo.numer(), q.lo.denom());
            let hi_s = match &q.hi {
                Some(h) => format!("{}/{}", h.numer(), h.denom()),
                None => "None".into(),
            };
            let mut k = vec![lo_s, hi_s, q.lo_o.to_string()];
            if q.hi.is_some() {
                k.push(q.hi_o.to_string());
            }
            k.extend([
                q.law.clone(),
                q.art_num.to_string(),
                q.para_num.to_string(),
                q.item_num.to_string(),
                q.conds.clone(),
                q.qqual.clone(),
                q.modal.clone().unwrap_or_default(),
                q.scoped.to_string(),
                q.anaph.to_string(),
                q.defin.to_string(),
                q.ext.to_string(),
                q.readings_one.to_string(),
            ]);
            match seen.get(&k).copied() {
                None => {
                    seen.insert(k, reps.len());
                    reps.push(q);
                }
                Some(idx) => {
                    // 같은 대표 열쇠로 묶이는 중복 레코드 사이에서도 내용 기준 정규 대표를 유지한다 (#886).
                    if q.full < reps[idx].full {
                        reps[idx] = q;
                    }
                }
            }
        }
        for i in 0..reps.len() {
            for j in i + 1..reps.len() {
                let (a, b) = (&reps[i], &reps[j]);
                if a.ext && b.ext {
                    continue;
                }
                // 같은 법령·조·항이라도 호가 다르면 별도 규범 단위라 건너뛰지 않는다 (#23).
                if a.law == b.law
                    && a.art_num == b.art_num
                    && a.para_num == b.para_num
                    && a.item_num == b.item_num
                {
                    continue;
                }
                // M1 (verify#3, verify#102): fam 격리 해제로 모인 서로 다른 기관의
                // 규정(조례·행정규칙)끼리는 서로를 구속하지 않으므로 수치 충돌 후보에서
                // 뺀다. norm 의 cross_org_ordin 과 같이 fam 의 @기관 접미로 판정하고,
                // 기관 접미가 없을 때만 level>=5 폴백(@ 없는 조례 fam, validNB-4)을 쓴다.
                let cross_org = match (
                    crate::norm::org_of_fam(&a.fam),
                    crate::norm::org_of_fam(&b.fam),
                ) {
                    (Some(x), Some(y)) => x != y,
                    _ => a.level >= 5 && b.level >= 5 && a.fam != b.fam,
                };
                if cross_org {
                    continue;
                }
                if a.conds != b.conds {
                    continue;
                }
                let m = |x: &Q, t: &str| x.modal.as_deref() == Some(t);
                if m(a, "PENALTY") || m(b, "PENALTY") || m(a, "DEEM") || m(b, "DEEM") {
                    continue;
                }
                // 쌍 검사는 순서와 무관하게 대칭으로 적용한다 (#758)
                if (a.subj.contains("다음각호") || b.subj.contains("다음각호"))
                    && !(a.law == b.law && a.art_num == b.art_num)
                {
                    continue;
                }
                if a.scoped || b.scoped {
                    continue;
                }
                if hangul_count(last_seg(&a.subj)) < 2 || hangul_count(last_seg(&b.subj)) < 2 {
                    continue;
                }
                let same_art = a.law == b.law && a.art_num == b.art_num && a.art_num < 600_000_000;
                if !same_art && (a.anaph || b.anaph || a.subj.starts_with("?/")) {
                    continue;
                }
                if a.qqual != b.qqual {
                    continue;
                }
                if (a.act.starts_with('|') || b.act.starts_with('|')) && !(a.defin && b.defin) {
                    continue;
                }
                let (lo, lo_o) = if a.lo > b.lo {
                    (&a.lo, a.lo_o)
                } else if b.lo > a.lo {
                    (&b.lo, b.lo_o)
                } else {
                    (&a.lo, a.lo_o || b.lo_o)
                };
                let (hi, hi_o) = match (&a.hi, &b.hi) {
                    (None, _) => (b.hi.as_ref(), b.hi_o),
                    (_, None) => (a.hi.as_ref(), a.hi_o),
                    (Some(ah), Some(bh)) => {
                        if ah < bh {
                            (Some(ah), a.hi_o)
                        } else if bh < ah {
                            (Some(bh), b.hi_o)
                        } else {
                            (Some(ah), a.hi_o || b.hi_o)
                        }
                    }
                };
                if let Some(hi) = hi {
                    if hi < lo || (hi == lo && (lo_o || hi_o)) {
                        let strict = a.defin
                            && b.defin
                            && a.readings_one
                            && b.readings_one
                            && a.subj == b.subj
                            && last_seg(&a.subj).contains('의')
                            && (same_art
                                || (!a.subj.starts_with("?/")
                                    && r.body.is_match(&a.subj)
                                    && !a.subj.contains('⟦')));
                        let o = Obj::new()
                            .s("grade", if strict { "B" } else { "C" })
                            .s("kind", "수치 불일치")
                            .raw("unit", &key.3)
                            .raw("subj", &key.1)
                            .raw("act", &key.2)
                            .raw("a", &a.full)
                            .raw("b", &b.full)
                            .end();
                        writeln!(out, "{o}").unwrap();
                        n_out += 1;
                    }
                }
                let _ = &a.v;
            }
        }
    }
    n_out
}

/// `fam` 에서 `(base_fam, Option<기관명>)` 을 분리한다 (verify#3 M1).
/// 격리 해제로 접힌 그룹(fam_group_key_ordinance)에서는 `@` 뒤가 자치법규의 지자체명이고,
/// 접히지 않은 그룹(행정규칙·학칙의 `fam@기관`)에서는 기관명이다. `shard::fam_group_key`·
/// `klaw_rec::fam_shard_base` 와 동일하게 빈 base·빈 접미를 거부한다.
fn split_fam_org(fam: &str) -> (&str, Option<&str>) {
    match fam.split_once('@') {
        Some((base, org)) => {
            // 기관명 앞뒤 공백 변형은 같은 기관으로 본다 (verify#104 validNB-3,
            // norm::org_of_fam 과 같은 최소 정규화: 내부 공백은 그대로 둔다).
            let org = org.trim();
            assert!(!org.is_empty(), "fam 지자체 접미가 비어 있다: {fam:?}");
            assert!(!base.is_empty(), "fam 이 비어 있다: {fam:?}");
            (base, Some(org))
        }
        None => {
            assert!(!fam.is_empty(), "fam 이 비어 있다: {fam:?}");
            (fam, None)
        }
    }
}

fn cluster_def_slice<'a>(slice: &[&'a Value], r: &Rx) -> Vec<(String, Vec<Vec<char>>, Vec<usize>)> {
    // bodies: 정규화 본문 → 정의 목록 (처음 나온 순서). 군집마다 구성원 본문을 모두 쥐고 비교한다 (#758).
    let mut keys: Vec<(String, Vec<Vec<char>>, Vec<usize>)> = Vec::new();
    let mut kidx: HashMap<String, usize> = HashMap::new();
    for (di, &d) in slice.iter().enumerate() {
        let body = s(d, "body");
        let nb = r.norm_def.replace_all(body, "").into_owned();
        // 정규화하면 비는 본문끼리는 원문이 같을 때만 같은 변형으로 본다 (#758)
        let key_nb = if nb.is_empty() {
            format!("\u{0}empty:{body}")
        } else {
            nb.clone()
        };
        if let Some(&k) = kidx.get(&key_nb) {
            keys[k].2.push(di);
            continue;
        }
        let nbc: Vec<char> = nb.chars().collect();
        let lnb = nbc.len();
        let mut hit = None;
        if !nb.is_empty() {
            for (ki, (_, members, _)) in keys.iter().enumerate() {
                // 첫 대표만이 아니라 군집 구성원 전부와 견줘 순서 의존을 줄인다 (#758)
                let similar = members.iter().any(|kc| {
                    let lk = kc.len();
                    if ((2 * lk.min(lnb)) as f64) < 0.9 * ((lk + lnb) as f64) {
                        return false;
                    }
                    let mut sm = Sm::new(kc, &nbc);
                    sm.real_quick_ratio() >= 0.9 && sm.quick_ratio() >= 0.9 && sm.ratio() >= 0.9
                });
                if similar {
                    hit = Some(ki);
                    break;
                }
            }
        }
        match hit {
            Some(k) => {
                keys[k].1.push(nbc);
                keys[k].2.push(di);
            }
            None => {
                kidx.insert(key_nb, keys.len());
                keys.push((nb, vec![nbc], vec![di]));
            }
        }
    }
    keys
}

fn emit_def_conflict_for_slice<W: Write>(
    slice: &[&Value],
    family_label: &str,
    require_org: Option<(&str, bool, usize)>,
    r: &Rx,
    out: &mut W,
) -> (u64, usize) {
    if slice.len() < 2 {
        return (0, slice.len());
    }
    let keys = cluster_def_slice(slice, r);
    let n_clusters = keys.len();
    if n_clusters <= 1 {
        return (0, n_clusters);
    }
    let should_emit = match require_org {
        // 전국 공통(국가법령) 단독 슬라이스: 외부 정의가 섞여 있어도 비외부 정의가 하나라도 있으면 방출 (#758)
        None => !slice.iter().all(|d| bool_field(d, "ext")),
        // 관할 슬라이스(국가법령 ∪ 해당 기관의 자치법규): 서로 다른 기관은 슬라이스가 분리돼 절대 섞이지 않는다.
        // 자치법규가 아닌 `fam@기관` 그룹(행정규칙)은 접히지 않아 국가법령 없이 그 기관 레코드만 이 슬라이스에
        // 들어오므로(nat 없음), 격리 해제 전과 같이 그 기관 안에서만 견준다 (verify#3 M1, blk-1).
        // 해당 기관 레코드가 속한 군집 ka 와 다른 군집 kb != ka 사이에 비외부 쌍(!(ext_a && ext_b))이 존재해야 하며,
        // 국가법령끼리 이미 불일치가 방출된 경우(nat_emitted) 자치법규 레코드가 새 군집을 만들지 않고 기존 국가 군집에
        // 얹히기만 한 재진술(ext=true 이거나 이미 비외부 국가 정의가 있는 군집에 합류)은 중복이라 건너뛴다 (verify#3 M1).
        Some((org, nat_emitted, nat_clusters)) => {
            let mut has_non_ext = vec![false; n_clusters];
            let mut has_org = vec![false; n_clusters];
            let mut has_org_non_ext = vec![false; n_clusters];
            let mut has_nat_non_ext = vec![false; n_clusters];
            for (ki, (_, _, members)) in keys.iter().enumerate() {
                for &di in members {
                    let d = slice[di];
                    let is_ext = bool_field(d, "ext");
                    let is_org = split_fam_org(s(d, "fam")).1 == Some(org);
                    if !is_ext {
                        has_non_ext[ki] = true;
                    }
                    if is_org {
                        has_org[ki] = true;
                        if !is_ext {
                            has_org_non_ext[ki] = true;
                        }
                    } else if !is_ext {
                        has_nat_non_ext[ki] = true;
                    }
                }
            }
            // 지자체 레코드가 만든 새 군집이 없고(n_clusters <= nat_clusters), 모든 비외부 지자체 레코드가
            // 이미 비외부 국가 정의가 있는 국가 군집에 합류했다면 국가 단독 방출과 같은 충돌의 재진술이다.
            let org_restates_only = n_clusters <= nat_clusters
                && (0..n_clusters).all(|ki| !has_org_non_ext[ki] || has_nat_non_ext[ki]);
            if nat_emitted && org_restates_only {
                false
            } else {
                (0..n_clusters).any(|ka| {
                    has_org[ka]
                        && (0..n_clusters)
                            .any(|kb| kb != ka && (has_org_non_ext[ka] || has_non_ext[kb]))
                })
            }
        }
    };
    if !should_emit {
        return (0, n_clusters);
    }
    let def_rep_key = |d: &Value| {
        (
            bool_field(d, "ext"),
            dumps(field(d, "law")),
            dumps(field(d, "law_name")),
            ksem_label(d),
            dumps(field(d, "text")),
            dumps(field(d, "body")),
        )
    };
    let reps: Vec<&Value> = keys
        .iter()
        .map(|(_, _, v)| {
            v.iter()
                .map(|&di| slice[di])
                .min_by_key(|d| def_rep_key(d))
                .unwrap()
        })
        .collect();
    // 표시할 변형은 등장 순서가 아니라 건수 많은 순으로 고르고(같으면 정규화 본문·대표 출처 순),
    // 변형 안의 대표 출처도 비외부 우선 내용 기준으로 골라 입력 순서에 의존하지 않게 한다 (#886).
    // 동률 비교는 군집 첫 등장 본문이 아니라 정규 대표 본문 기준이다. 입력 순서가
    // 바뀌어도 변형 순서와 6개 절단 탈락이 달라지지 않는다 (#886).
    let rep_nb: Vec<String> = reps
        .iter()
        .map(|d| r.norm_def.replace_all(s(d, "body"), "").into_owned())
        .collect();
    // 정렬 비교마다 대표 키 문자열을 다시 만들지 않게 미리 계산한다.
    let rep_keys: Vec<_> = reps.iter().map(|d| def_rep_key(d)).collect();
    let mut order: Vec<usize> = (0..keys.len()).collect();
    order.sort_by(|&ia, &ib| {
        keys[ib]
            .2
            .len()
            .cmp(&keys[ia].2.len())
            .then_with(|| rep_nb[ia].cmp(&rep_nb[ib]))
            .then_with(|| rep_keys[ia].cmp(&rep_keys[ib]))
    });
    let variants = arr(order.iter().take(6).map(|&ki| {
        let v = &keys[ki].2;
        let d0 = reps[ki];
        Obj::new()
            .raw("law", &dumps(field(d0, "law_name")))
            .s("art", &ksem_label(d0))
            .raw("text", &dumps(field(d0, "text")))
            .n("count", v.len())
            .end()
    }));
    let mut o = Obj::new()
        .s("grade", "M")
        .s("kind", "정의 불일치")
        .raw("term", &dumps(field(slice[0], "term")))
        .raw("family", &crate::py::js(family_label))
        .raw("variants", &variants);
    if keys.len() > 6 {
        // 변형 절단을 표시 없이 버리지 않는다 (#758). 빠진 변형의 건수 합도 남긴다 (#886).
        let omitted_members: usize = order.iter().skip(6).map(|&ki| keys[ki].2.len()).sum();
        o = o
            .n("variants_omitted", keys.len() - 6)
            .n("variants_omitted_members", omitted_members);
    }
    let o = o.end();
    writeln!(out, "{o}").unwrap();
    (1, n_clusters)
}

pub fn check_def_shard<W: Write>(path: &str, out: &mut W) -> u64 {
    let g = Grouped::open(path, Kind::Def);
    let r = rx();
    let mut n_out = 0;
    for gi in 0..g.groups.len() {
        // 그룹이 1건이어도 모든 레코드의 필수 필드를 검증해 깨진 레코드가 침묵 통과하지 않게 한다 (#886).
        let ds = g.read(gi);
        let mut base_fam: Option<&str> = None;
        let mut nat: Vec<&Value> = Vec::new();
        let mut by_org: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
        for d in &ds {
            bool_field(d, "ext");
            bool_field(d, "ordinance");
            s(d, "text");
            s(d, "body");
            s(d, "law_name");
            let _ = ksem_label(d);
            let (base, org) = split_fam_org(s(d, "fam"));
            if let Some(prev) = base_fam {
                assert_eq!(prev, base, "같은 정의 그룹 안에서 base fam 이 갈렸다");
            } else {
                base_fam = Some(base);
            }
            match org {
                None => nat.push(d),
                Some(o) => by_org.entry(o).or_default().push(d),
            }
        }
        if ds.len() < 2 {
            continue;
        }
        let base = base_fam.unwrap();
        let (emitted_nat, nat_clusters) = emit_def_conflict_for_slice(&nat, base, None, r, out);
        n_out += emitted_nat;
        let nat_emitted = emitted_nat > 0;
        for (org, org_rows) in &by_org {
            let mut slice = Vec::with_capacity(nat.len() + org_rows.len());
            slice.extend_from_slice(&nat);
            slice.extend_from_slice(org_rows);
            let fam_label = format!("{base}@{org}");
            let (emitted_org, _) = emit_def_conflict_for_slice(
                &slice,
                &fam_label,
                Some((org, nat_emitted, nat_clusters)),
                r,
                out,
            );
            n_out += emitted_org;
        }
    }
    n_out
}

/// analysis.negative_cycle (Bellman–Ford, 활성 간선 집합 안에서 음수 순환 1개 탐지)
fn negative_cycle_active(
    n: usize,
    edges: &[(usize, usize, i128)],
    active: &[bool],
) -> Option<Vec<usize>> {
    let mut dist = vec![0i128; n];
    let mut parent: Vec<Option<usize>> = vec![None; n];
    let mut x: Option<usize> = None;
    for _ in 0..n {
        x = None;
        for (k, &(u, v, w)) in edges.iter().enumerate() {
            if !active[k] {
                continue;
            }
            if dist[u] + w < dist[v] {
                dist[v] = dist[u] + w;
                parent[v] = Some(k);
                if x.is_none() {
                    x = Some(v);
                }
            }
        }
        if x.is_none() {
            return None;
        }
    }
    let mut x = x.unwrap();
    for _ in 0..n {
        x = edges[parent[x].expect("parent None")].0;
    }
    let mut cyc = Vec::new();
    let mut v = x;
    loop {
        let k = parent[v].expect("parent None");
        cyc.push(k);
        v = edges[k].0;
        if v == x {
            break;
        }
    }
    cyc.reverse();
    Some(cyc)
}

fn dl_event(d: &Value, k: &str) -> String {
    // 사건 이름 앞뒤의 공백은 같은 사건을 다른 노드로 갈라 놓으므로 다듬고, 빈 이름은 거부한다 (#886).
    let ev = crate::py::py_strip(s(d, k));
    assert!(!ev.is_empty(), "{k} 사건 이름이 비어 있다");
    ev.to_string()
}

fn dl_source_key(d: &Value) -> (String, String, String, i128, i128, String, bool) {
    // 같은 간선의 출처 대표와 sources 순서를 입력 순서와 무관하게 정한다 (#886).
    (
        dumps(field(d, "law")),
        dumps(field(d, "law_name")),
        ksem_label(d),
        i(d, "para"),
        item_of(d),
        dumps(field(d, "text")),
        bool_field(d, "ext"),
    )
}

fn check_dl_slice<W: Write>(
    slice: &[&Value],
    fam_label: &str,
    require_org: Option<&str>,
    out: &mut W,
) -> (u64, bool) {
    let mut ev: HashMap<String, usize> = HashMap::new();
    let mut edges: Vec<(usize, usize, i128)> = Vec::new();
    let mut eidx: HashMap<(usize, usize, i128), usize> = HashMap::new();
    let mut srcs: Vec<Vec<&Value>> = Vec::new();
    for &d in slice {
        let f = dl_event(d, "e_from");
        let u = {
            let l = ev.len();
            *ev.entry(f).or_insert(l)
        };
        let t = dl_event(d, "e_to");
        let v = {
            let l = ev.len();
            *ev.entry(t).or_insert(l)
        };
        let w = i(d, "w");
        if u != v || w < 0 {
            if let Some(&idx) = eidx.get(&(u, v, w)) {
                srcs[idx].push(d);
            } else {
                let idx = edges.len();
                eidx.insert((u, v, w), idx);
                edges.push((u, v, w));
                srcs.push(vec![d]);
            }
        }
    }
    if edges.is_empty() {
        return (0, false);
    }
    for v in srcs.iter_mut() {
        v.sort_by_cached_key(|d| dl_source_key(d));
    }
    // 간선 대표 출처: 내용 기준 정렬에서 첫 번째 비외부 출처, 없으면 첫 출처
    let rep_src: Vec<&Value> = srcs
        .iter()
        .map(|v| {
            v.iter()
                .copied()
                .find(|d| !bool_field(d, "ext"))
                .unwrap_or(v[0])
        })
        .collect();
    let edge_ext: Vec<bool> = srcs
        .iter()
        .map(|v| v.iter().all(|d| bool_field(d, "ext")))
        .collect();
    let edge_has_org: Vec<bool> = srcs
        .iter()
        .map(|v| {
            require_org
                .is_some_and(|org| v.iter().any(|d| split_fam_org(s(d, "fam")).1 == Some(org)))
        })
        .collect();
    let edge_org_non_ext: Vec<bool> = srcs
        .iter()
        .map(|v| {
            require_org.is_some_and(|org| {
                v.iter()
                    .any(|d| split_fam_org(s(d, "fam")).1 == Some(org) && !bool_field(d, "ext"))
            })
        })
        .collect();
    let edge_nat_exists: Vec<bool> = srcs
        .iter()
        .map(|v| v.iter().any(|d| split_fam_org(s(d, "fam")).1.is_none()))
        .collect();
    let edge_nat_non_ext: Vec<bool> = srcs
        .iter()
        .map(|v| {
            v.iter()
                .any(|d| split_fam_org(s(d, "fam")).1.is_none() && !bool_field(d, "ext"))
        })
        .collect();

    let n = ev.len();
    let lin: Vec<(Vec<i128>, i128)> = edges
        .iter()
        .map(|&(u, v, w)| {
            let mut a = vec![0i128; n];
            a[v] += 1;
            a[u] -= 1;
            (a, w)
        })
        .collect();
    let mut emitted_rows: Vec<(String, String)> = Vec::new();
    // 찾은 순환의 간선을 전부 끄면 간선을 공유하는 두 번째 순환을 놓친다.
    // 간선 하나씩 끈 갈래를 모두 탐색하고 같은 순환은 한 번만 낸다 (#758).
    let mut stack: Vec<Vec<bool>> = vec![vec![true; edges.len()]];
    let mut seen_active: HashSet<Vec<bool>> = HashSet::new();
    let mut seen_cycles: HashSet<Vec<usize>> = HashSet::new();
    let mut rounds = 0usize;
    let mut truncated = false;
    while let Some(active) = stack.pop() {
        // 이미 본 활성 집합은 라운드로 세지 않는다. 상한은 실제로 남은 미탐색 갈래에만 적용한다 (#886).
        if !seen_active.insert(active.clone()) {
            continue;
        }
        if rounds >= 8192 {
            // 전수 탐색 상한 도달: 이 활성 집합은 아직 탐색하지 않았으므로 절단을 통계에 표시한다
            truncated = true;
            break;
        }
        rounds += 1;
        let Some(cyc) = negative_cycle_active(n, &edges, &active) else {
            continue;
        };
        if cyc.is_empty() {
            continue;
        }
        for &k in &cyc {
            let mut next = active.clone();
            next[k] = false;
            stack.push(next);
        }
        let mut cyc_key = cyc.clone();
        cyc_key.sort_unstable();
        cyc_key.dedup();
        if !seen_cycles.insert(cyc_key) {
            continue;
        }
        if cyc.iter().all(|&k| edge_ext[k]) {
            continue;
        }
        if require_org.is_some() {
            // M1 (verify#3): 해당 지자체 출처가 하나도 참여하지 않은 순수 국가법령 순환은
            // 국가 단독 슬라이스에서 이미 방출되므로 중복 내지 않는다.
            if !cyc.iter().any(|&k| edge_has_org[k]) {
                continue;
            }
            // 국가법령만으로 이미 비외부 순환이 완성되는데(모든 간선이 국가법령에도 있고 그중 비외부 국가 간선이 있다)
            // 해당 지자체 출처가 외부 맥락(ext=true)으로만 얹히거나, 이미 비외부 국가 출처가 있는 기존 간선을
            // 재진술(비외부 조례가 같은 간선에 출처만 보탬)할 뿐이면 중복 방출하지 않는다 (verify#3 M1).
            let all_nat_edges = cyc.iter().all(|&k| edge_nat_exists[k]);
            let any_nat_non_ext = cyc.iter().any(|&k| edge_nat_non_ext[k]);
            let org_restates_only = cyc
                .iter()
                .all(|&k| !edge_org_non_ext[k] || edge_nat_non_ext[k]);
            if all_nat_edges && any_nat_non_ext && org_restates_only {
                continue;
            }
        }
        let lam: Vec<i128> = (0..edges.len()).map(|k| cyc.contains(&k) as i128).collect();
        let comb_zero = (0..n).all(|j| {
            lin.iter()
                .zip(&lam)
                .map(|((a, _), l)| l * a[j])
                .sum::<i128>()
                == 0
        });
        let rhs: i128 = lin.iter().zip(&lam).map(|((_, b), l)| l * b).sum();
        if !(comb_zero && rhs < 0) {
            continue;
        }
        let mut used: Vec<usize> = (0..edges.len()).filter(|k| cyc.contains(k)).collect();
        used.sort_by(|&ka, &kb| {
            let (sa, sb) = (rep_src[ka], rep_src[kb]);
            let key_a = (
                dumps(field(sa, "law_name")),
                ksem_label(sa),
                edges[ka].2,
                dl_event(sa, "e_from"),
                dl_event(sa, "e_to"),
            );
            let key_b = (
                dumps(field(sb, "law_name")),
                ksem_label(sb),
                edges[kb].2,
                dl_event(sb, "e_from"),
                dl_event(sb, "e_to"),
            );
            key_a.cmp(&key_b)
        });
        let mut vmap: HashMap<usize, usize> = HashMap::new();
        for &k in &used {
            let (u, v, _) = edges[k];
            let l = vmap.len();
            vmap.entry(u).or_insert(l);
            let l = vmap.len();
            vmap.entry(v).or_insert(l);
        }
        let m_v = vmap.len();
        let lin_j = arr(used.iter().map(|&k| {
            let (u, v, w) = edges[k];
            let mut a = vec![0i128; m_v];
            a[vmap[&v]] += 1;
            a[vmap[&u]] -= 1;
            format!("[{}, {}]", arr(a.iter().map(|x| x.to_string())), w)
        }));
        let mut cons_keys = Vec::new();
        let cons = arr(used.iter().map(|&k| {
            let s = rep_src[k];
            let law_j = dumps(field(s, "law_name"));
            let art_j = ksem_label(s);
            let from_j = crate::py::js(&dl_event(s, "e_from"));
            let to_j = crate::py::js(&dl_event(s, "e_to"));
            cons_keys.push(format!("{law_j}|{art_j}|{}|{from_j}|{to_j}", edges[k].2));
            let mut co = Obj::new()
                .raw("law", &law_j)
                .s("art", &art_j)
                .n("w", edges[k].2)
                .raw("from", &from_j)
                .raw("to", &to_j)
                .raw("text", &dumps(field(s, "text")));
            if srcs[k].len() > 1 {
                // 같은 간선의 다른 법령 출처도 함께 낸다 (#758). 순서는 내용 기준 정렬을 따른다 (#886).
                let all = arr(srcs[k].iter().map(|d| {
                    Obj::new()
                        .raw("law", &dumps(field(d, "law_name")))
                        .s("art", &ksem_label(d))
                        .raw("text", &dumps(field(d, "text")))
                        .end()
                }));
                co = co.raw("sources", &all);
            }
            co.end()
        }));
        let sort_key = cons_keys.join(";;");
        let o = Obj::new()
            .s("grade", "C")
            .s("kind", "기한 모순")
            .raw("fam", &crate::py::js(fam_label))
            .raw("lin", &lin_j)
            .raw("lam", &arr(used.iter().map(|_| "1")))
            .raw("constraints", &cons)
            .end();
        if emitted_rows.len() >= 128 {
            truncated = true;
            break;
        }
        emitted_rows.push((sort_key, o));
    }
    emitted_rows.sort_by(|a, b| a.0.cmp(&b.0));
    let mut n_out = 0u64;
    for (_, o) in emitted_rows {
        writeln!(out, "{o}").unwrap();
        n_out += 1;
    }
    (n_out, truncated)
}

/// (방출 행 수, 탐색 상한에 닿아 절단된 그룹 수). 상한 도달은 패닉이 아니라 절단으로 표시한다.
pub fn check_dl_shard<W: Write>(path: &str, out: &mut W) -> (u64, u64) {
    let g = Grouped::open(path, Kind::Dl);
    let mut n_out = 0;
    let mut n_truncated = 0u64;
    for gi in 0..g.groups.len() {
        let ds = g.read(gi);
        let mut base_fam: Option<&str> = None;
        let mut nat: Vec<&Value> = Vec::new();
        let mut by_org: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
        // 버려지는 자기 간선(가중치 0 이상)·단일 지자체 레코드도 법령 이름·조·사건 이름·가중치를 모두 검증한다 (#886).
        for d in &ds {
            bool_field(d, "ext");
            bool_field(d, "ordinance");
            s(d, "text");
            s(d, "law");
            s(d, "law_name");
            let _ = ksem_label(d);
            let _ = dl_event(d, "e_from");
            let _ = dl_event(d, "e_to");
            let _ = i(d, "w");
            let (base, org) = split_fam_org(s(d, "fam"));
            if let Some(prev) = base_fam {
                assert_eq!(prev, base, "같은 기한 그룹 안에서 base fam 이 갈렸다");
            } else {
                base_fam = Some(base);
            }
            match org {
                None => nat.push(d),
                Some(o) => by_org.entry(o).or_default().push(d),
            }
        }
        let Some(base) = base_fam else {
            continue;
        };
        let mut group_truncated = false;
        if !nat.is_empty() {
            let (emitted, trunc) = check_dl_slice(&nat, base, None, out);
            n_out += emitted;
            group_truncated |= trunc;
        }
        for (org, org_rows) in &by_org {
            let mut slice = Vec::with_capacity(nat.len() + org_rows.len());
            slice.extend_from_slice(&nat);
            slice.extend_from_slice(org_rows);
            let fam_label = format!("{base}@{org}");
            let (emitted, trunc) = check_dl_slice(&slice, &fam_label, Some(org), out);
            n_out += emitted;
            group_truncated |= trunc;
        }
        if group_truncated {
            n_truncated += 1;
        }
    }
    (n_out, n_truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definition_conflicts_emit_only_grade_m_mechanical_signal() {
        let dir = std::env::temp_dir().join(format!("klaw_norm_def_grade_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shard_p = dir.join("def-00.jsonl");
        let rows = [
            serde_json::json!({
                "fam": "시험법",
                "term": "공직자",
                "scope": "법",
                "law": "000001",
                "law_name": "시험법",
                "art": 2000,
                "para": 1,
                "item": 1000,
                "body": "소속 공무원 및 무기계약직 근로자 전원을 말한다",
                "text": "\"공직자\"란 소속 공무원 및 무기계약직 근로자 전원을 말한다.",
                "ext": false
            }),
            serde_json::json!({
                "fam": "시험법",
                "term": "공직자",
                "scope": "법",
                "law": "000001",
                "law_name": "시험법",
                "art": 2000,
                "para": 1,
                "item": 2000,
                "body": "선출직 정무직 위원만을 말한다",
                "text": "\"공직자\"란 선출직 정무직 위원만을 말한다.",
                "ext": false
            }),
        ];
        std::fs::write(
            &shard_p,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let mut buf = Vec::new();
        let n = check_def_shard(&shard_p.to_string_lossy(), &mut buf);
        assert_eq!(n, 1);
        let emitted: Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(emitted["grade"], "M");
        assert_eq!(emitted["kind"], "정의 불일치");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn qty_national_vs_ordinance_conflict_and_cross_org_skip_m1() {
        // INV-10 (verify#3): fam@지자체 격리를 풀어 국가법령↔조례 수치 충돌을 찾되,
        // 서로 다른 지자체 조례끼리는 충돌로 내지 않는다.
        let dir = std::env::temp_dir().join(format!(
            "klaw_norm_qty_m1_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let row = |fam: &str, law: &str, level: i64, years: i64| {
            serde_json::json!({
                "fam": fam,
                "subj": "심의위원회 위원",
                "act": "임기",
                "kind": "년",
                "law": law,
                "level": level,
                "art": 5000,
                "para": 1,
                "lo": [years, 1],
                "hi": [years, 1],
                "lo_open": false,
                "hi_open": false,
                "mod": "OBL",
                "conds": [],
                "qqual": null,
                "anaph": false,
                "defin": false,
                "ext": false,
                "readings": 1,
                "text": "심의위원회 위원의 임기를 정한다."
            })
        };
        let run = |name: &str, rows: &[Value]| -> u64 {
            let p = dir.join(name);
            std::fs::write(
                &p,
                rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
            )
            .unwrap();
            let mut buf = Vec::new();
            check_qty_shard(&p.to_string_lossy(), &mut buf)
        };
        // 양성: 법률 2년 vs 서울 조례 3년 — 격리 해제 전에는 그룹이 갈려 못 찾던 충돌
        assert_eq!(
            run(
                "qty-pos.jsonl",
                &[
                    row("임기시험법", "000001", 1, 2),
                    row("임기시험법@서울특별시", "000002", 5, 3)
                ]
            ),
            1
        );
        // 음성 1: 서울 조례 3년 vs 부산 조례 2년 — 지자체가 달라 구속 관계가 없다
        assert_eq!(
            run(
                "qty-neg1.jsonl",
                &[
                    row("임기시험법@서울특별시", "000002", 5, 3),
                    row("임기시험법@부산광역시", "000003", 5, 2)
                ]
            ),
            0
        );
        // 음성 2: 법률 2년 vs 서울 조례 2년 — 구간이 같아 충돌이 아니다
        assert_eq!(
            run(
                "qty-neg2.jsonl",
                &[
                    row("임기시험법", "000001", 1, 2),
                    row("임기시험법@서울특별시", "000002", 5, 2)
                ]
            ),
            0
        );
        // 음성 3: org 누락으로 fam 에 '@' 가 없는 조례(level 5) vs 다른 지자체 조례 —
        // level 로 조례를 판정하므로 norm 처럼 지자체 간 쌍을 건너뛴다 (validNB-4)
        assert_eq!(
            run(
                "qty-neg3.jsonl",
                &[
                    row("임기시험법", "000002", 5, 3),
                    row("임기시험법@부산광역시", "000003", 5, 2)
                ]
            ),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn qty_conflict_between_items_of_same_para_is_not_skipped_23() {
        // INV-10 (#23): 같은 법령·조·항이라도 호가 다르면 별도 규범 단위다.
        // 호를 읽지 않고 건너뛰면 호끼리의 수량 충돌이 침묵으로 빠진다.
        let dir = std::env::temp_dir().join(format!(
            "klaw_norm_qty_item_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let row_opt = |item: Option<Value>, years: i64| {
            let mut v = serde_json::json!({
                "fam": "임기시험법",
                "subj": "심의위원회 위원",
                "act": "임기",
                "kind": "년",
                "law": "000001",
                "level": 1,
                "art": 5000,
                "para": 1,
                "lo": [years, 1],
                "hi": [years, 1],
                "lo_open": false,
                "hi_open": false,
                "mod": "OBL",
                "conds": [],
                "qqual": null,
                "anaph": false,
                "defin": false,
                "ext": false,
                "readings": 1,
                "text": "심의위원회 위원의 임기를 정한다."
            });
            if let Some(it) = item {
                v.as_object_mut().unwrap().insert("item".into(), it);
            }
            v
        };
        let row = |item: i64, years: i64| row_opt(Some(serde_json::json!(item)), years);
        let row_no_item = |years: i64| row_opt(None, years);
        let row_null_item = |years: i64| row_opt(Some(Value::Null), years);
        let run = |name: &str, rows: &[Value]| -> u64 {
            let p = dir.join(name);
            let body: String = rows.iter().map(|r| format!("{r}\n")).collect();
            std::fs::write(&p, body).unwrap();
            let mut buf = Vec::new();
            check_qty_shard(&p.to_string_lossy(), &mut buf)
        };
        // 양성: 제1호 2년 vs 제2호 3년 — 같은 항의 다른 호끼리 분리 구간 충돌
        assert_eq!(run("qty-item-pos.jsonl", &[row(1000, 2), row(2000, 3)]), 1);
        // 음성 1: 같은 호 안의 두 레코드는 같은 위치라 건너뛴다 (기존 동작 유지)
        assert_eq!(run("qty-item-neg1.jsonl", &[row(1000, 2), row(1000, 3)]), 0);
        // 음성 2: 다른 호라도 구간이 같으면 충돌이 아니다
        assert_eq!(run("qty-item-neg2.jsonl", &[row(1000, 2), row(2000, 2)]), 0);
        // 음성 3: 호 없는(0) 레코드끼리는 같은 위치로 건너뛴다
        assert_eq!(run("qty-item-neg3.jsonl", &[row(0, 2), row(0, 3)]), 0);

        // NB-1: 대표 중복 제거 열쇠에 item_num 고정 (같은 구간의 다른 호가 대표 하나로 접히지 않음)
        assert_eq!(
            run(
                "qty-item-dedup3-fwd.jsonl",
                &[row(1000, 2), row(2000, 2), row(1000, 3)],
            ),
            1
        );
        assert_eq!(
            run(
                "qty-item-dedup3-rev.jsonl",
                &[row(1000, 3), row(2000, 2), row(1000, 2)],
            ),
            1
        );
        assert_eq!(
            run(
                "qty-item-dedup3-three-items.jsonl",
                &[row(1000, 3), row(2000, 2), row(3000, 2)],
            ),
            2
        );
        assert_eq!(
            run(
                "qty-item-dedup3-branch.jsonl",
                &[row(1001, 2), row(1002, 2), row(1001, 3)],
            ),
            1
        );

        // NB-2a: 가지 호(제1호의1 vs 제1호의2, 본호 vs 가지 호) 양성 및 같은 가지 호 음성 대조
        assert_eq!(
            run("qty-item-branch-pos.jsonl", &[row(1001, 2), row(1002, 3)]),
            1
        );
        assert_eq!(
            run(
                "qty-item-main-vs-branch-pos.jsonl",
                &[row(1000, 2), row(1001, 3)],
            ),
            1
        );
        assert_eq!(
            run("qty-item-branch-neg.jsonl", &[row(1001, 2), row(1001, 3)]),
            0
        );

        // NB-2b: 호 없음(0 · 키 누락 · null) 대 숫자 호 양성 및 호 없음 표현 간 동치 음성 대조
        assert_eq!(
            run("qty-item-zero-vs-num.jsonl", &[row(0, 2), row(1000, 3)]),
            1
        );
        assert_eq!(
            run(
                "qty-item-missing-vs-num.jsonl",
                &[row_no_item(2), row(1000, 3)],
            ),
            1
        );
        assert_eq!(
            run(
                "qty-item-null-vs-num.jsonl",
                &[row_null_item(2), row(1000, 3)],
            ),
            1
        );
        assert_eq!(
            run(
                "qty-item-missing-neg.jsonl",
                &[row_no_item(2), row_no_item(3)],
            ),
            0
        );
        assert_eq!(
            run(
                "qty-item-null-neg.jsonl",
                &[row_null_item(2), row_null_item(3)],
            ),
            0
        );
        assert_eq!(
            run(
                "qty-item-missing-vs-zero-neg.jsonl",
                &[row_no_item(2), row(0, 3)],
            ),
            0
        );
        assert_eq!(
            run(
                "qty-item-null-vs-zero-neg.jsonl",
                &[row_null_item(2), row(0, 3)],
            ),
            0
        );
        assert_eq!(
            run(
                "qty-item-missing-vs-null-neg.jsonl",
                &[row_no_item(2), row_null_item(3)],
            ),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 수치 레코드의 `level` 은 생산자가 항상 방출하므로 누락·비정수는 엄격 타이핑 계약 위반이다.
    /// 0 으로 방어하지 않고 즉시 panic 해야 조례가 국가법령으로 오분류되지 않는다 (norm.rs 와 같은 계약).
    #[test]
    #[should_panic(expected = "level")]
    fn qty_record_without_level_panics_strict_typing() {
        // 다른 필드는 모두 정상이고 level 만 빠진 레코드.
        let row = serde_json::json!({
            "fam": "임기시험법@서울특별시",
            "subj": "심의위원회 위원",
            "act": "임기",
            "kind": "년",
            "law": "000002",
            "art": 5000,
            "para": 1,
            "lo": [3, 1],
            "hi": [3, 1],
            "lo_open": false,
            "hi_open": false,
            "mod": "OBL",
            "conds": [],
            "qqual": null,
            "anaph": false,
            "defin": false,
            "ext": false,
            "readings": 1,
            "text": "심의위원회 위원의 임기를 정한다."
        });
        assert!(row.get("level").is_none());
        let _ = Q::new(row);
    }

    #[test]
    #[should_panic(expected = "level")]
    fn qty_record_with_non_integer_level_panics_strict_typing() {
        let row = serde_json::json!({
            "fam": "임기시험법@서울특별시",
            "subj": "심의위원회 위원",
            "act": "임기",
            "kind": "년",
            "law": "000002",
            "level": "5",
            "art": 5000,
            "para": 1,
            "lo": [3, 1],
            "hi": [3, 1],
            "lo_open": false,
            "hi_open": false,
            "mod": "OBL",
            "conds": [],
            "qqual": null,
            "anaph": false,
            "defin": false,
            "ext": false,
            "readings": 1,
            "text": "심의위원회 위원의 임기를 정한다."
        });
        let _ = Q::new(row);
    }

    #[test]
    fn qty_dedup_does_not_drop_unconditional_child_sharing_parent_interval() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_norm_qty_dedup_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let shard_p = dir.join("qty-00.jsonl");
        let rows = [
            // 법률: 조건부(conds 있음) 3년 — 이전에는 같은 구간 [3, 3]이 선행하면 아래 시행령 레코드를 덮어썼음
            serde_json::json!({
                "fam": "임기시험법",
                "subj": "심의위원회 위원",
                "act": "임기",
                "kind": "년",
                "law": "000001",
                "level": 1,
                "art": 2000,
                "para": 1,
                "lo": [3, 1],
                "hi": [3, 1],
                "lo_open": false,
                "hi_open": false,
                "mod": "OBL",
                "conds": ["재난이 발생한 경우"],
                "qqual": null,
                "anaph": false,
                "defin": false,
                "ext": false,
                "readings": 1,
                "text": "재난이 발생한 경우 심의위원회 위원의 임기는 3년으로 한다."
            }),
            // 시행령: 무조건(conds 비어 있음) 3년 — 이전에는 (lo,hi) 중복 제거로 탈락
            serde_json::json!({
                "fam": "임기시험법",
                "subj": "심의위원회 위원",
                "act": "임기",
                "kind": "년",
                "law": "000002",
                "level": 2,
                "art": 3000,
                "para": 1,
                "lo": [3, 1],
                "hi": [3, 1],
                "lo_open": false,
                "hi_open": false,
                "mod": "OBL",
                "conds": [],
                "qqual": null,
                "anaph": false,
                "defin": false,
                "ext": false,
                "readings": 1,
                "text": "심의위원회 위원의 임기는 3년으로 한다."
            }),
            // 법률: 무조건 2년 (시행령 3년과 분리 구간)
            serde_json::json!({
                "fam": "임기시험법",
                "subj": "심의위원회 위원",
                "act": "임기",
                "kind": "년",
                "law": "000001",
                "level": 1,
                "art": 5000,
                "para": 1,
                "lo": [2, 1],
                "hi": [2, 1],
                "lo_open": false,
                "hi_open": false,
                "mod": "OBL",
                "conds": [],
                "qqual": null,
                "anaph": false,
                "defin": false,
                "ext": false,
                "readings": 1,
                "text": "심의위원회 위원의 임기는 2년으로 한다."
            }),
        ];
        std::fs::write(
            &shard_p,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let mut buf = Vec::new();
        let n = check_qty_shard(&shard_p.to_string_lossy(), &mut buf);
        assert!(
            n >= 1,
            "시행령 무조건 10일 이내 규범이 법률 조건부 규범에 가려 탈락하지 않아야 한다"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_dl_shard_emits_all_independent_cycles_order_independently_and_skips_ext_only() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_norm_dl_multi_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let c1_a = serde_json::json!({
            "fam": "기한시험법", "law": "000001", "law_name": "기한시험법",
            "art": 1000, "para": 1, "item": 1000, "ext": false,
            "e_from": "신청", "e_to": "통보", "w": -10,
            "text": "신청일 10일 전까지 통보해야 한다."
        });
        let c1_b = serde_json::json!({
            "fam": "기한시험법", "law": "000001", "law_name": "기한시험법",
            "art": 1000, "para": 1, "item": 2000, "ext": false,
            "e_from": "통보", "e_to": "신청", "w": 5,
            "text": "통보한 날부터 5일 이내에 신청해야 한다."
        });
        let c2_a = serde_json::json!({
            "fam": "기한시험법", "law": "000001", "law_name": "기한시험법",
            "art": 2000, "para": 1, "item": 0, "ext": false,
            "e_from": "개시", "e_to": "승인", "w": -20,
            "text": "개시일 20일 전까지 승인해야 한다."
        });
        let c2_b = serde_json::json!({
            "fam": "기한시험법", "law": "000001", "law_name": "기한시험법",
            "art": 2000, "para": 2, "item": 0, "ext": false,
            "e_from": "승인", "e_to": "개시", "w": 7,
            "text": "승인한 날부터 7일 이내에 개시해야 한다."
        });
        let ext_a = serde_json::json!({
            "fam": "기한시험법", "law": "999999", "law_name": "문맥전용법",
            "art": 3000, "para": 1, "item": 0, "ext": true,
            "e_from": "등록", "e_to": "심사", "w": -15,
            "text": "등록일 15일 전까지 심사해야 한다."
        });
        let ext_b = serde_json::json!({
            "fam": "기한시험법", "law": "999999", "law_name": "문맥전용법",
            "art": 3000, "para": 2, "item": 0, "ext": true,
            "e_from": "심사", "e_to": "등록", "w": 3,
            "text": "심사한 날부터 3일 이내에 등록해야 한다."
        });

        let p_fwd = dir.join("dl-fwd.jsonl");
        let p_rev = dir.join("dl-rev.jsonl");
        let fwd = [&c1_a, &c1_b, &c2_a, &c2_b, &ext_a, &ext_b];
        let rev = [&ext_b, &c2_b, &c2_a, &ext_a, &c1_b, &c1_a];
        std::fs::write(
            &p_fwd,
            fwd.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        std::fs::write(
            &p_rev,
            rev.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();

        let mut buf_fwd = Vec::new();
        let mut buf_rev = Vec::new();
        assert_eq!(
            check_dl_shard(&p_fwd.to_string_lossy(), &mut buf_fwd),
            (2, 0)
        );
        assert_eq!(
            check_dl_shard(&p_rev.to_string_lossy(), &mut buf_rev),
            (2, 0)
        );
        assert_eq!(
            String::from_utf8(buf_fwd).unwrap(),
            String::from_utf8(buf_rev).unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct TempShardGuard(std::path::PathBuf);
    impl Drop for TempShardGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    fn write_temp_other_shard(tag: &str, row: &Value) -> TempShardGuard {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "klaw_norm_other_{tag}_{}_{}_{}.jsonl",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&p, format!("{row}\n")).unwrap();
        TempShardGuard(p)
    }

    #[test]
    #[should_panic(expected = "ordinance")]
    fn check_def_shard_panics_on_non_bool_ordinance() {
        let row = serde_json::json!({
            "fam": "건축법@서울특별시", "term": "건축물", "scope": "조례", "scope_key": "",
            "law": "ORD1", "law_name": "서울특별시 건축 조례", "art": 2000, "para": 1, "item": 0,
            "body": "공작물", "text": "\"건축물\"이란 공작물을 말한다.",
            "ext": false, "ordinance": "false"
        });
        let g = write_temp_other_shard("def_nonbool", &row);
        let mut out = Vec::new();
        let _ = check_def_shard(g.0.to_str().unwrap(), &mut out);
    }

    #[test]
    #[should_panic(expected = "ordinance")]
    fn check_dl_shard_panics_on_non_bool_ordinance() {
        let row = serde_json::json!({
            "fam": "건축법@서울특별시", "law": "ORD1", "law_name": "서울특별시 건축 조례",
            "art": 4000, "para": 1, "item": 0, "ext": false, "ordinance": 1,
            "e_from": "신청", "e_to": "통보", "w": -5, "text": "통보일 5일 전까지 신청해야 한다."
        });
        let g = write_temp_other_shard("dl_nonbool", &row);
        let mut out = Vec::new();
        let _ = check_dl_shard(g.0.to_str().unwrap(), &mut out);
    }

    #[test]
    #[should_panic(expected = "ordinance 가 참거짓이 아니다")]
    fn bool_field_rejects_non_bool_ordinance_directly() {
        let _ = bool_field(&serde_json::json!({ "ordinance": "true" }), "ordinance");
    }

    #[test]
    fn check_def_and_dl_shards_accept_valid_bool_or_absent_ordinance() {
        let def_ok = serde_json::json!({
            "fam": "건축법@서울특별시", "term": "건축물", "scope": "조례", "scope_key": "",
            "law": "ORD1", "law_name": "서울특별시 건축 조례", "art": 2000, "para": 1, "item": 0,
            "body": "공작물", "text": "\"건축물\"이란 공작물을 말한다.",
            "ext": false, "ordinance": true
        });
        let gd = write_temp_other_shard("def_ok", &def_ok);
        let mut out_d = Vec::new();
        assert_eq!(check_def_shard(gd.0.to_str().unwrap(), &mut out_d), 0);

        let dl_ok = serde_json::json!({
            "fam": "건축법@서울특별시", "law": "ORD1", "law_name": "서울특별시 건축 조례",
            "art": 4000, "para": 1, "item": 0, "ext": false, "ordinance": false,
            "e_from": "신청", "e_to": "통보", "w": 5, "text": "신청한 날부터 5일 이내에 통보해야 한다."
        });
        let gl = write_temp_other_shard("dl_ok", &dl_ok);
        let mut out_l = Vec::new();
        assert_eq!(check_dl_shard(gl.0.to_str().unwrap(), &mut out_l), (0, 0));

        assert!(bool_field(
            &serde_json::json!({"ordinance": true}),
            "ordinance"
        ));
        assert!(!bool_field(
            &serde_json::json!({"ordinance": false}),
            "ordinance"
        ));
        assert!(!bool_field(&serde_json::json!({}), "ordinance"));
    }
}
