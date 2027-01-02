//! 법령별 레코드 캐시 파일(`sem/_rec/<법령>.pkl`, #180·#186)을 파이썬 pickle 로 쓰고, 색인(`sem/_rec_index.pkl`)을 읽고 쓴다.
//!
//! 파이썬 `ksemcheck._worker_disk` 가 쓰는 것과 같은 값을 쓴다:
//! `(ver_key, sha, csig, st, recs)`
//! - ver_key = `(VERSION, REC_VERSION, np_avail)` (부르는 쪽이 JSON 배열로 준다)
//! - csig = `_ctx_sig(law_ctx(l, chains))` = `(fam, level, tuple(sorted(skip_arts)), tuple(chain or ()))`
//! - st 의 `_COUNTER_STATS` 칸은 `collections.Counter`(열쇠가 목록이면 튜플), recs 는 다섯 목록의 튜플이고
//!   규범(norms)의 `conds` 원소는 튜플이다(`_st_from_rec`, `_recs_from_rec` 와 같음).
//!
//! 색인은 `(ver_key, {lid: (sha, csig)})`. 읽을 때는 작은 pickle 부분집합(파이썬 pickle 이 이 꼴에 쓰는 op)만 받는다.
//! 레코드 파일은 한 법령씩 쓰고, 어느 프로세스도 모든 법령의 레코드를 쥐지 않는다.

use crate::rec::{law_ctx, Records};
use crate::util::R;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

pub const COUNTER_STATS: &[&str] = &[
    "unit", "level", "mod", "rule", "fail", "tail", "at", "tags", "expired",
];

/// `_rec_path(rec_dir, lid)`: 이름으로 쓰기 어려운 법령ID 는 sha256 을 쓴다
pub fn rec_path(dir: &Path, lid: &str) -> PathBuf {
    let name = if crate::safe_law_id(lid) {
        lid.to_string()
    } else {
        let d = Sha256::digest(lid.as_bytes());
        let mut s = String::from("h");
        for b in d {
            s.push_str(&format!("{b:02x}"));
        }
        s
    };
    dir.join(format!("{name}.pkl"))
}

/// pickle 값(쓰기·읽기 공용). Counter 는 `collections.Counter(dict)`.
#[derive(Clone, Debug, PartialEq)]
pub enum P {
    None,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    Str(String),
    List(Vec<P>),
    Tuple(Vec<P>),
    Dict(Vec<(P, P)>),
    Counter(Vec<(P, P)>),
}

impl P {
    pub fn from_json(v: &Value) -> P {
        match v {
            Value::Null => P::None,
            Value::Bool(b) => P::Bool(*b),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    P::Int(i)
                } else if let Some(u) = n.as_u64() {
                    P::UInt(u)
                } else {
                    P::Float(n.as_f64().unwrap())
                }
            }
            Value::String(s) => P::Str(s.clone()),
            Value::Array(a) => P::List(a.iter().map(P::from_json).collect()),
            Value::Object(m) => P::Dict(
                m.iter()
                    .map(|(k, v)| (P::Str(k.clone()), P::from_json(v)))
                    .collect(),
            ),
        }
    }

    /// JSON 배열은 튜플로 (한 단계만)
    pub fn tuple_of(v: &Value) -> P {
        match v {
            Value::Array(a) => P::Tuple(a.iter().map(P::from_json).collect()),
            x => P::from_json(x),
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            P::None => Value::Null,
            P::Bool(b) => Value::Bool(*b),
            P::Int(i) => Value::Number((*i).into()),
            P::UInt(u) => Value::Number((*u).into()),
            P::Float(f) => serde_json::Number::from_f64(*f)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            P::Str(s) => Value::String(s.clone()),
            P::List(items) | P::Tuple(items) => {
                Value::Array(items.iter().map(P::to_json).collect())
            }
            P::Dict(items) => {
                let mut m = serde_json::Map::with_capacity(items.len());
                for (k, v) in items {
                    let ks = match k {
                        P::Str(s) => s.clone(),
                        other => other.to_json().to_string(),
                    };
                    m.insert(ks, v.to_json());
                }
                Value::Object(m)
            }
            P::Counter(items) => Value::Array(
                items
                    .iter()
                    .map(|(k, v)| Value::Array(vec![k.to_json(), v.to_json()]))
                    .collect(),
            ),
        }
    }

    /// Python pickle(`0x80 0x04`...) 오피코드 없이 `P` 값을 정규화(canonical) 인코딩한 서명 바이트를
    /// 돌려준다 (`#2` segpack pickle 제거). 타입·길이·구조는 태그와 길이 접두사로 구분되지만,
    /// 의미 동등한 아래 정규화 동치류는 의도적으로 같은 바이트로 접히므로 값 전체에 대한
    /// 1:1 단사(injective)는 아니다.
    /// - `Dict`/`Counter` 항목은 직렬화된 `(key, val)` 바이트 순으로 정렬해 삽입 순서(중복 키의
    ///   상대 순서 포함)에 비의존하는 결정성(`INV-06`)을 보장한다. 항목 개수 자체는 보존된다.
    /// - `-0.0` 과 `+0.0`, 다양한 `NaN` 비트열을 단일 정규 비트패턴으로 접는다.
    pub fn to_canonical_sig_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32);
        out.extend_from_slice(b"KSIG1");
        self.write_canonical_sig(&mut out);
        out
    }

    fn write_canonical_sig(&self, out: &mut Vec<u8>) {
        match self {
            P::None => out.push(0x00),
            P::Bool(false) => out.push(0x01),
            P::Bool(true) => out.push(0x02),
            P::Int(i) => {
                out.push(0x03);
                out.extend_from_slice(&i.to_le_bytes());
            }
            P::UInt(u) => {
                out.push(0x04);
                out.extend_from_slice(&u.to_le_bytes());
            }
            P::Float(f) => {
                out.push(0x05);
                let bits = if f.is_nan() {
                    0x7ff8_0000_0000_0000u64
                } else if *f == 0.0 {
                    0u64
                } else {
                    f.to_bits()
                };
                out.extend_from_slice(&bits.to_le_bytes());
            }
            P::Str(s) => {
                out.push(0x06);
                out.extend_from_slice(&(s.len() as u64).to_le_bytes());
                out.extend_from_slice(s.as_bytes());
            }
            P::List(items) => {
                out.push(0x07);
                out.extend_from_slice(&(items.len() as u64).to_le_bytes());
                for x in items {
                    x.write_canonical_sig(out);
                }
            }
            P::Tuple(items) => {
                out.push(0x08);
                out.extend_from_slice(&(items.len() as u64).to_le_bytes());
                for x in items {
                    x.write_canonical_sig(out);
                }
            }
            P::Dict(items) => {
                out.push(0x09);
                let mut enc_entries: Vec<(Vec<u8>, Vec<u8>)> = items
                    .iter()
                    .map(|(k, v)| {
                        let mut kb = Vec::new();
                        k.write_canonical_sig(&mut kb);
                        let mut vb = Vec::new();
                        v.write_canonical_sig(&mut vb);
                        (kb, vb)
                    })
                    .collect();
                enc_entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                out.extend_from_slice(&(enc_entries.len() as u64).to_le_bytes());
                for (kb, vb) in enc_entries {
                    out.extend_from_slice(&kb);
                    out.extend_from_slice(&vb);
                }
            }
            P::Counter(items) => {
                out.push(0x0A);
                let mut enc_entries: Vec<(Vec<u8>, Vec<u8>)> = items
                    .iter()
                    .map(|(k, v)| {
                        let mut kb = Vec::new();
                        k.write_canonical_sig(&mut kb);
                        let mut vb = Vec::new();
                        v.write_canonical_sig(&mut vb);
                        (kb, vb)
                    })
                    .collect();
                enc_entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                out.extend_from_slice(&(enc_entries.len() as u64).to_le_bytes());
                for (kb, vb) in enc_entries {
                    out.extend_from_slice(&kb);
                    out.extend_from_slice(&vb);
                }
            }
        }
    }
}

/// `st_pickle` 의 역변환: `collections.Counter` 를 `[[k, v], ...]` 배열로 복원한다.
pub fn st_from_pickle(p: &P) -> R<Value> {
    let P::Dict(items) = p else {
        return Err("recpkl: st is not a dict".into());
    };
    let mut m = serde_json::Map::with_capacity(items.len());
    for (k, v) in items {
        let P::Str(ks) = k else {
            return Err("recpkl: st key is not a str".into());
        };
        if m.contains_key(ks) {
            return Err(format!("recpkl: st 에 중복 열쇠가 있습니다: {ks:?}"));
        }
        let jv = if COUNTER_STATS.contains(&ks.as_str()) {
            match v {
                P::Counter(entries) | P::Dict(entries) => Value::Array(
                    entries
                        .iter()
                        .map(|(ek, ev)| Value::Array(vec![ek.to_json(), ev.to_json()]))
                        .collect(),
                ),
                other => other.to_json(),
            }
        } else {
            v.to_json()
        };
        m.insert(ks.clone(), jv);
    }
    Ok(Value::Object(m))
}

/// `recs_pickle` 의 역변환: 5-원소 튜플을 `Records` 로 복원한다.
pub fn recs_from_pickle(p: &P) -> R<Records> {
    let P::Tuple(items) = p else {
        return Err("recpkl: recs is not a tuple".into());
    };
    if items.len() != 5 {
        return Err(format!("recpkl: recs len {} != 5", items.len()));
    }
    let to_vec = |p: &P| -> R<Vec<Value>> {
        match p {
            P::List(xs) | P::Tuple(xs) => Ok(xs.iter().map(P::to_json).collect()),
            _ => Err("recpkl: recs slot is not a list".into()),
        }
    };
    Ok(Records {
        norms: to_vec(&items[0])?,
        qtys: to_vec(&items[1])?,
        defs: to_vec(&items[2])?,
        typing: to_vec(&items[3])?,
        dls: to_vec(&items[4])?,
        qty_dropped: 0,
        local_reserve: indexmap::IndexMap::new(),
    })
}

/// `_st_from_rec(st)`
pub fn st_pickle(st: &Value) -> R<P> {
    let m = st.as_object().ok_or("st is not an object")?;
    let mut out = Vec::with_capacity(m.len());
    for (k, v) in m {
        let pv = if COUNTER_STATS.contains(&k.as_str()) {
            let arr = v
                .as_array()
                .ok_or_else(|| format!("st[{k}] is not a list"))?;
            let mut items = Vec::with_capacity(arr.len());
            for x in arr {
                let pair = x
                    .as_array()
                    .filter(|p| p.len() == 2)
                    .ok_or_else(|| format!("st[{k}] item is not a pair"))?;
                items.push((P::tuple_of(&pair[0]), P::from_json(&pair[1])));
            }
            P::Counter(items)
        } else {
            P::from_json(v)
        };
        out.push((P::Str(k.clone()), pv));
    }
    Ok(P::Dict(out))
}

/// `_recs_from_rec(recs)`: 바깥은 튜플, 규범의 conds 원소는 튜플
pub fn recs_pickle(r: &Records) -> P {
    let norms = r
        .norms
        .iter()
        .map(|n| match n {
            Value::Object(m) if m.contains_key("conds") => P::Dict(
                m.iter()
                    .map(|(k, v)| {
                        let pv = if k == "conds" {
                            match v {
                                Value::Array(a) => P::List(a.iter().map(P::tuple_of).collect()),
                                x => P::from_json(x),
                            }
                        } else {
                            P::from_json(v)
                        };
                        (P::Str(k.clone()), pv)
                    })
                    .collect(),
            ),
            x => P::from_json(x),
        })
        .collect();
    let list = |v: &[Value]| P::List(v.iter().map(P::from_json).collect());
    P::Tuple(vec![
        P::List(norms),
        list(&r.qtys),
        list(&r.defs),
        list(&r.typing),
        list(&r.dls),
    ])
}

/// `fams` 팬아웃이 수량·정의·기한 행까지 넓어진 뒤의 ctx_sig 표지 (#20).
/// 표지가 없는 옛 캐시 항목과는 서명이 갈려 재분석된다 (과소 무효화 방지).
pub const FAMS_FANOUT_SIG: &str = "fams-fanout:qty-def-dl-v1";

/// `_ctx_sig(law_ctx(l, chains, ord_deleg))`
pub fn ctx_sig(
    law: &Value,
    chains: Option<&serde_json::Map<String, Value>>,
    ord_deleg: Option<&std::sync::Arc<crate::rec::OrdDeleg>>,
) -> R<P> {
    let c = law_ctx(law, chains, ord_deleg)?;
    let mut skip: Vec<i64> = c.skip_arts.iter().copied().collect();
    skip.sort();
    let chain = match &c.chain {
        Some(Value::Array(a)) => P::Tuple(a.iter().map(P::from_json).collect()),
        _ => P::Tuple(vec![]),
    };
    let expired = P::Tuple(
        c.expired
            .into_iter()
            .map(|(a, p, it, d, b)| {
                P::Tuple(vec![
                    P::Int(a),
                    P::Int(p),
                    P::Int(it),
                    P::Tuple(vec![P::Int(d[0]), P::Int(d[1]), P::Int(d[2])]),
                    P::Bool(b),
                ])
            })
            .collect(),
    );
    let mut items = vec![
        P::Str(c.fam),
        P::Int(c.level),
        P::Tuple(skip.into_iter().map(P::Int).collect()),
        chain,
        expired,
    ];
    if !c.doc.is_empty() {
        items.push(P::Str(c.doc));
        items.push(match c.case_atom {
            Some(a) => P::Str(a),
            None => P::None,
        });
        let fams = c.fams.unwrap_or_default();
        let has_fams = !fams.is_empty();
        items.push(P::Tuple(fams.into_iter().map(P::Str).collect()));
        if has_fams {
            // #20: 수량·정의·기한 행까지 fams 팬아웃이 넓어져 옛 캐시 행과 산출이 다르다.
            items.push(P::Str(FAMS_FANOUT_SIG.into()));
        }
    }
    if let Some(od) = c.ord_deleg {
        items.push(P::Str(od.sig.clone()));
    }
    Ok(P::Tuple(items))
}

// ---------------------------------------------------------------- 쓰기 (protocol 4, memo 없음)

fn enc(b: &mut Vec<u8>, v: &P) {
    match v {
        P::None => b.push(b'N'),
        P::Bool(true) => b.push(0x88),
        P::Bool(false) => b.push(0x89),
        P::Int(i) => enc_int(b, *i as i128),
        P::UInt(u) => enc_int(b, *u as i128),
        P::Float(f) => {
            b.push(b'G');
            b.extend_from_slice(&f.to_be_bytes());
        }
        P::Str(s) => enc_str(b, s),
        P::List(items) => {
            b.push(b']');
            for ch in items.chunks(1000) {
                if ch.len() == 1 {
                    enc(b, &ch[0]);
                    b.push(b'a');
                } else {
                    b.push(b'(');
                    for x in ch {
                        enc(b, x);
                    }
                    b.push(b'e');
                }
            }
        }
        P::Tuple(items) => match items.len() {
            0 => b.push(b')'),
            1..=3 => {
                for x in items {
                    enc(b, x);
                }
                b.push([0x85, 0x86, 0x87][items.len() - 1]);
            }
            _ => {
                b.push(b'(');
                for x in items {
                    enc(b, x);
                }
                b.push(b't');
            }
        },
        P::Dict(items) => enc_dict(b, items),
        P::Counter(items) => {
            enc_str(b, "collections");
            enc_str(b, "Counter");
            b.push(0x93); // STACK_GLOBAL
            enc_dict(b, items);
            b.push(0x85); // TUPLE1
            b.push(b'R'); // REDUCE
        }
    }
}

fn enc_dict(b: &mut Vec<u8>, items: &[(P, P)]) {
    b.push(b'}');
    for ch in items.chunks(1000) {
        if ch.len() == 1 {
            enc(b, &ch[0].0);
            enc(b, &ch[0].1);
            b.push(b's');
        } else {
            b.push(b'(');
            for (k, v) in ch {
                enc(b, k);
                enc(b, v);
            }
            b.push(b'u');
        }
    }
}

fn enc_str(b: &mut Vec<u8>, s: &str) {
    let n = s.len();
    if n < 256 {
        b.push(0x8c);
        b.push(n as u8);
    } else if n <= u32::MAX as usize {
        b.push(b'X');
        b.extend_from_slice(&(n as u32).to_le_bytes());
    } else {
        b.push(0x8d);
        b.extend_from_slice(&(n as u64).to_le_bytes());
    }
    b.extend_from_slice(s.as_bytes());
}

fn enc_int(b: &mut Vec<u8>, i: i128) {
    if (0..256).contains(&i) {
        b.push(b'K');
        b.push(i as u8);
    } else if (0..65536).contains(&i) {
        b.push(b'M');
        b.extend_from_slice(&(i as u16).to_le_bytes());
    } else if i >= i32::MIN as i128 && i <= i32::MAX as i128 {
        b.push(b'J');
        b.extend_from_slice(&(i as i32).to_le_bytes());
    } else {
        // LONG1: 2 의 보수 little-endian, 가장 짧게
        let bytes = i.to_le_bytes();
        let mut n = 16;
        while n > 1 {
            let top = bytes[n - 1];
            let next_sign = bytes[n - 2] & 0x80;
            if (top == 0 && next_sign == 0) || (top == 0xff && next_sign != 0) {
                n -= 1;
            } else {
                break;
            }
        }
        b.push(0x8a);
        b.push(n as u8);
        b.extend_from_slice(&bytes[..n]);
    }
}

pub fn dumps(v: &P) -> Vec<u8> {
    let mut b = vec![0x80, 4];
    enc(&mut b, v);
    b.push(b'.');
    b
}

/// 임시 파일에 쓰고 이름을 바꾼다 (`f"{path}.{pid}.tmp"` → path)
pub fn write_atomic(path: &Path, bytes: &[u8]) -> R<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    {
        let mut f = std::fs::File::create(&tmp).map_err(|e| format!("OSError: {e}"))?;
        f.write_all(bytes).map_err(|e| format!("OSError: {e}"))?;
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("OSError: {e}"))
}

/// 법령 하나의 레코드 캐시 파일을 쓴다 (`_worker_disk`)
pub fn write_rec(dir: &Path, ver: &P, law: &Value, csig: P, st: &Value, recs: &Records) -> R<()> {
    let lid = crate::text::py_str(law.get("id").unwrap_or(&Value::Null));
    let sha = P::from_json(law.get("sha256").unwrap_or(&Value::Null));
    let v = P::Tuple(vec![
        ver.clone(),
        sha,
        csig,
        st_pickle(st)?,
        recs_pickle(recs),
    ]);
    write_atomic(&rec_path(dir, &lid), &dumps(&v))
}

/// 법령 하나의 레코드 캐시 파일(`sem/_rec/<법령>.pkl`)을 읽어 `(st, recs)` 를 복원한다 (#383).
/// 파일이 없거나 손상되었거나 `(ver, sha, csig)` 가 맞지 않으면 `Ok(None)` 을 돌려주어 재계산으로 폴백한다.
pub fn read_rec(dir: &Path, ver: &P, law: &Value, csig: &P) -> R<Option<(Value, Records)>> {
    let lid = crate::text::py_str(law.get("id").unwrap_or(&Value::Null));
    let path = rec_path(dir, &lid);
    let Ok(data) = read_capped(&path) else {
        return Ok(None);
    };
    let Ok(P::Tuple(t)) = loads(&data) else {
        return Ok(None);
    };
    if t.len() != 5 {
        return Ok(None);
    }
    let sha = P::from_json(law.get("sha256").unwrap_or(&Value::Null));
    if &t[0] != ver || t[1] != sha || &t[2] != csig {
        return Ok(None);
    }
    let Ok(st) = st_from_pickle(&t[3]) else {
        return Ok(None);
    };
    let Ok(recs) = recs_from_pickle(&t[4]) else {
        return Ok(None);
    };
    Ok(Some((st, recs)))
}

// ---------------------------------------------------------------- 색인 읽기

/// 캐시 파일 상한(#910). 레코드 캐시·색인은 법령 하나 또는 요약이라 수 MB 를 넘지 않는다.
/// 넘치면 읽지 않고 오류로 돌려 부르는 쪽이 `Ok(None)` 폴백을 타게 한다.
const MAX_PKL_BYTES: usize = 64 << 20;

fn read_capped(path: &Path) -> std::io::Result<Vec<u8>> {
    let f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    if len > MAX_PKL_BYTES as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("pickle file declares {len} bytes (limit {MAX_PKL_BYTES})"),
        ));
    }
    let mut out = Vec::with_capacity(len.min(MAX_PKL_BYTES as u64) as usize);
    use std::io::Read;
    f.take(MAX_PKL_BYTES as u64 + 1).read_to_end(&mut out)?;
    if out.len() > MAX_PKL_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("pickle file exceeds {MAX_PKL_BYTES} bytes"),
        ));
    }
    Ok(out)
}

/// 읽는 동안의 값(#910). 리스트·딕셔너리·튜플은 피클 메모와 스택이 같은 객체를 가리키도록 공유 참조로 둔다.
/// 여기서 `clone()` 은 깊은 복제가 아니라 참조 세기만 올린다. 최종 `P` 나무는 `snap_obj` 가 상한 안에서 만든다.
#[derive(Clone)]
enum Obj {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Rc<str>),
    List(Rc<RefCell<Vec<Obj>>>),
    Tuple(Rc<Vec<Obj>>),
    Dict(Rc<RefCell<Vec<(Obj, Obj)>>>),
    Counter(Rc<RefCell<Vec<(Obj, Obj)>>>),
}

/// 스냅샷 깊이·노드·바이트 상한 (#910). 공유 DAG 의 지수 전개와 깊은 중첩의 스택 넘침을 오류로 끊는다.
const MAX_SNAP_DEPTH: usize = 512;
const MAX_SNAP_NODES: usize = 2 << 20;
const MAX_SNAP_BYTES: usize = 128 << 20;
/// 읽는 동안 만드는 값·저장 항목의 총량과 메모 항목 수 상한 (#910). 정상 레코드·색인은 이보다 작다.
const MAX_OBJ_ALLOC: usize = 4 << 20;
const MAX_MEMO_ENTRIES: usize = 1 << 20;

/// 공유 객체의 현재 내용을 PV 나무로 뜬다. 스스로를 참조하는 고리는 빈 컨테이너로 끊는다.
fn snap_obj(o: &Obj, active: &mut Vec<usize>, depth: usize, budget: &mut (usize, usize)) -> R<P> {
    if depth > MAX_SNAP_DEPTH || budget.0 == 0 {
        return Err("pickle: snapshot too deep or too large".into());
    }
    budget.0 -= 1;
    let leaf_bytes = match o {
        Obj::Str(s) => s.len(),
        _ => 0,
    };
    if leaf_bytes > budget.1 {
        return Err("pickle: snapshot too deep or too large".into());
    }
    budget.1 -= leaf_bytes;
    Ok(match o {
        Obj::None => P::None,
        Obj::Bool(b) => P::Bool(*b),
        Obj::Int(i) => P::Int(*i),
        Obj::Float(f) => P::Float(*f),
        Obj::Str(s) => P::Str(s.to_string()),
        Obj::Tuple(rc) => {
            let id = Rc::as_ptr(rc) as *const () as usize;
            if active.contains(&id) {
                return Ok(P::Tuple(Vec::new()));
            }
            active.push(id);
            let items = rc
                .iter()
                .map(|x| snap_obj(x, active, depth + 1, budget))
                .collect::<R<Vec<P>>>();
            active.pop();
            P::Tuple(items?)
        }
        Obj::List(rc) => {
            let id = Rc::as_ptr(rc) as *const () as usize;
            if active.contains(&id) {
                return Ok(P::List(Vec::new()));
            }
            active.push(id);
            let items = rc
                .borrow()
                .iter()
                .map(|x| snap_obj(x, active, depth + 1, budget))
                .collect::<R<Vec<P>>>();
            active.pop();
            P::List(items?)
        }
        Obj::Dict(rc) => snap_pairs(rc, false, active, depth, budget)?,
        Obj::Counter(rc) => snap_pairs(rc, true, active, depth, budget)?,
    })
}

fn snap_pairs(
    rc: &Rc<RefCell<Vec<(Obj, Obj)>>>,
    counter: bool,
    active: &mut Vec<usize>,
    depth: usize,
    budget: &mut (usize, usize),
) -> R<P> {
    let id = Rc::as_ptr(rc) as *const () as usize;
    if active.contains(&id) {
        return Ok(if counter {
            P::Counter(Vec::new())
        } else {
            P::Dict(Vec::new())
        });
    }
    active.push(id);
    let items = rc
        .borrow()
        .iter()
        .map(|(k, v)| {
            Ok((
                snap_obj(k, active, depth + 1, budget)?,
                snap_obj(v, active, depth + 1, budget)?,
            ))
        })
        .collect::<R<Vec<(P, P)>>>();
    active.pop();
    Ok(if counter {
        P::Counter(items?)
    } else {
        P::Dict(items?)
    })
}

fn snap(o: &Obj) -> R<P> {
    let mut budget = (MAX_SNAP_NODES, MAX_SNAP_BYTES);
    snap_obj(o, &mut Vec::new(), 0, &mut budget)
}

/// 깊은 중첩 값의 drop 재귀가 스택을 넘기지 않도록 자식을 작업 목록으로 풀어 버린다 (#910).
impl Drop for Obj {
    fn drop(&mut self) {
        fn drain(o: &mut Obj, work: &mut Vec<Obj>) {
            match o {
                Obj::Tuple(rc) if Rc::strong_count(rc) == 1 => {
                    if let Some(v) = Rc::get_mut(rc) {
                        work.append(v);
                    }
                }
                Obj::List(rc) if Rc::strong_count(rc) == 1 => {
                    if let Some(cell) = Rc::get_mut(rc) {
                        if let Ok(mut v) = cell.try_borrow_mut() {
                            work.append(&mut v);
                        }
                    }
                }
                Obj::Dict(rc) | Obj::Counter(rc) if Rc::strong_count(rc) == 1 => {
                    if let Some(cell) = Rc::get_mut(rc) {
                        if let Ok(mut v) = cell.try_borrow_mut() {
                            for (k, val) in v.drain(..) {
                                work.push(k);
                                work.push(val);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let mut work: Vec<Obj> = Vec::new();
        drain(self, &mut work);
        while let Some(mut o) = work.pop() {
            drain(&mut o, &mut work);
        }
    }
}

/// `loads` 가 만든 가변 컨테이너 등록부. 자기 참조 고리(예: 자기 자신을 담은 목록)는
/// 내부 참조 때문에 `Obj` 의 drop 작업 목록만으로는 풀리지 않아 고립된 채 누수된다.
/// `loads` 가 끝날 때(성공·오류 모두) 등록된 컨테이너의 내부 간선을 먼저 끊어
/// 남은 참조가 정상적으로 해제되게 한다. 스냅샷(`P`)은 이미 복사본이라 영향이 없다.
#[derive(Default)]
struct CycleGuard {
    lists: Vec<Weak<RefCell<Vec<Obj>>>>,
    dicts: Vec<Weak<RefCell<Vec<(Obj, Obj)>>>>,
}

impl Drop for CycleGuard {
    fn drop(&mut self) {
        for w in &self.lists {
            if let Some(rc) = w.upgrade() {
                if let Ok(mut v) = rc.try_borrow_mut() {
                    v.clear();
                }
            }
        }
        for w in &self.dicts {
            if let Some(rc) = w.upgrade() {
                if let Ok(mut v) = rc.try_borrow_mut() {
                    v.clear();
                }
            }
        }
    }
}

/// 파이썬 pickle 의 부분집합을 읽는다(색인처럼 None·bool·int·float·str·tuple·list·dict 만 든 것).
/// 모르는 op 를 만나면 오류(부르는 쪽은 빈 색인으로 본다: 파이썬도 읽지 못하면 빈 색인).
///
/// #910: 메모와 스택은 공유 참조(`Rc`)를 든다. 예전처럼 MEMOIZE·BINPUT·BINGET 마다 값을 깊이 복제하면
/// 빈 목록 하나를 40번 복제하는 수백 바이트짜리 피클이 2^40 개 잎을 할당하려다 OOM 으로 죽었다.
/// 여기서는 값·항목 수를 예산으로 세어 넘치면 오류를 돌려주고, 최종 `P` 나무는 깊이·노드·바이트 상한
/// 안에서만 만든다. 깊은 사슬과 순환 참조의 해제는 반복 작업 목록으로 처리한다.
pub fn loads(data: &[u8]) -> R<P> {
    enum S {
        V(Obj),
        Mark,
    }
    // 스택·메모보다 먼저 선언해 그것들이 먼저 떨어진 뒤 고리를 끊는다.
    let mut cycles = CycleGuard::default();
    let mut st: Vec<S> = vec![];
    let mut memo: HashMap<u32, Obj> = HashMap::new();
    // 만든 값·저장 항목의 수. 스택·용기가 들고 있는 참조를 모두 센다.
    let mut alloc: usize = 0;
    let mut charge = |n: usize| -> R<()> {
        alloc = alloc
            .checked_add(n)
            .ok_or_else(|| "pickle: too many objects".to_string())?;
        if alloc > MAX_OBJ_ALLOC {
            return Err("pickle: too many objects".into());
        }
        Ok(())
    };
    let memo_put = |memo: &mut HashMap<u32, Obj>, k: u32, v: Obj| -> R<()> {
        if !memo.contains_key(&k) && memo.len() >= MAX_MEMO_ENTRIES {
            return Err("pickle: too many memo entries".into());
        }
        memo.insert(k, v);
        Ok(())
    };
    let mut i = 0usize;
    let take = |i: &mut usize, n: usize| -> R<&[u8]> {
        if n > data.len().saturating_sub(*i) {
            return Err("pickle: truncated".into());
        }
        let s = &data[*i..*i + n];
        *i += n;
        Ok(s)
    };
    fn pop_mark(st: &mut Vec<S>) -> R<Vec<Obj>> {
        let mut out = vec![];
        loop {
            match st.pop() {
                Some(S::V(v)) => out.push(v),
                Some(S::Mark) => break,
                None => return Err("pickle: no mark".into()),
            }
        }
        out.reverse();
        Ok(out)
    }
    fn pop_v(st: &mut Vec<S>) -> R<Obj> {
        match st.pop() {
            Some(S::V(v)) => Ok(v),
            _ => Err("pickle: value expected".into()),
        }
    }
    loop {
        let op = take(&mut i, 1)?[0];
        match op {
            0x80 => {
                take(&mut i, 1)?;
            }
            0x95 => {
                take(&mut i, 8)?;
            } // FRAME
            b'.' => {
                // 종료 표지 앞 스택에 여분 값이 남거나 표지 뒤에 잉여 바이트가 붙은 피클은 거부한다 (#22).
                if st.len() != 1 {
                    return Err("pickle: 종료 표지 앞 스택에 여분 값이 남았습니다".into());
                }
                let root = pop_v(&mut st)?;
                if i != data.len() {
                    return Err(format!(
                        "pickle: 종료 표지 뒤 잉여 바이트 {}개",
                        data.len() - i
                    ));
                }
                return snap(&root);
            }
            b'N' => {
                charge(1)?;
                st.push(S::V(Obj::None))
            }
            0x88 => {
                charge(1)?;
                st.push(S::V(Obj::Bool(true)))
            }
            0x89 => {
                charge(1)?;
                st.push(S::V(Obj::Bool(false)))
            }
            b'K' => {
                let v = take(&mut i, 1)?[0];
                charge(1)?;
                st.push(S::V(Obj::Int(v as i64)))
            }
            b'M' => {
                let v = take(&mut i, 2)?;
                charge(1)?;
                st.push(S::V(Obj::Int(u16::from_le_bytes([v[0], v[1]]) as i64)))
            }
            b'J' => {
                let v = take(&mut i, 4)?;
                charge(1)?;
                st.push(S::V(Obj::Int(
                    i32::from_le_bytes([v[0], v[1], v[2], v[3]]) as i64
                )))
            }
            0x8a => {
                let n = take(&mut i, 1)?[0] as usize;
                let v = take(&mut i, n)?;
                if n > 8 {
                    return Err("pickle: long too big".into());
                }
                let mut x: i64 = 0;
                for (k, byte) in v.iter().enumerate() {
                    x |= (*byte as i64) << (8 * k);
                }
                if n > 0 && n < 8 && v[n - 1] & 0x80 != 0 {
                    x -= 1i64 << (8 * n);
                }
                charge(1)?;
                st.push(S::V(Obj::Int(x)))
            }
            b'G' => {
                let v = take(&mut i, 8)?;
                charge(1)?;
                st.push(S::V(Obj::Float(f64::from_be_bytes(v.try_into().unwrap()))))
            }
            0x8c | b'X' | 0x8d => {
                let n = match op {
                    0x8c => take(&mut i, 1)?[0] as usize,
                    b'X' => u32::from_le_bytes(take(&mut i, 4)?.try_into().unwrap()) as usize,
                    _ => u64::from_le_bytes(take(&mut i, 8)?.try_into().unwrap()) as usize,
                };
                let s = std::str::from_utf8(take(&mut i, n)?).map_err(|e| e.to_string())?;
                charge(1)?;
                st.push(S::V(Obj::Str(Rc::from(s))))
            }
            b')' => {
                charge(1)?;
                st.push(S::V(Obj::Tuple(Rc::new(vec![]))))
            }
            0x85 | 0x86 | 0x87 => {
                let n = (op - 0x84) as usize;
                let mut v = vec![];
                for _ in 0..n {
                    v.push(pop_v(&mut st)?);
                }
                v.reverse();
                charge(n + 1)?;
                st.push(S::V(Obj::Tuple(Rc::new(v))))
            }
            b'(' => st.push(S::Mark),
            b't' => {
                let v = pop_mark(&mut st)?;
                charge(v.len() + 1)?;
                st.push(S::V(Obj::Tuple(Rc::new(v))))
            }
            b']' => {
                charge(1)?;
                let rc = Rc::new(RefCell::new(vec![]));
                cycles.lists.push(Rc::downgrade(&rc));
                st.push(S::V(Obj::List(rc)))
            }
            b'}' => {
                charge(1)?;
                let rc = Rc::new(RefCell::new(vec![]));
                cycles.dicts.push(Rc::downgrade(&rc));
                st.push(S::V(Obj::Dict(rc)))
            }
            b'a' => {
                let x = pop_v(&mut st)?;
                charge(1)?;
                match st.last_mut() {
                    Some(S::V(Obj::List(l))) => l.borrow_mut().push(x),
                    _ => return Err("pickle: append".into()),
                }
            }
            b'e' => {
                let xs = pop_mark(&mut st)?;
                charge(xs.len())?;
                match st.last_mut() {
                    Some(S::V(Obj::List(l))) => l.borrow_mut().extend(xs),
                    _ => return Err("pickle: appends".into()),
                }
            }
            b's' => {
                let v = pop_v(&mut st)?;
                let k = pop_v(&mut st)?;
                charge(2)?;
                match st.last_mut() {
                    Some(S::V(Obj::Dict(d))) => d.borrow_mut().push((k, v)),
                    _ => return Err("pickle: setitem".into()),
                }
            }
            b'u' => {
                let xs = pop_mark(&mut st)?;
                charge(xs.len())?;
                match st.last_mut() {
                    Some(S::V(Obj::Dict(d))) => {
                        let mut it = xs.into_iter();
                        while let (Some(k), Some(v)) = (it.next(), it.next()) {
                            d.borrow_mut().push((k, v));
                        }
                    }
                    _ => return Err("pickle: setitems".into()),
                }
            }
            0x94 => {
                // MEMOIZE
                let v = match st.last() {
                    Some(S::V(v)) => v.clone(),
                    _ => return Err("pickle: memoize".into()),
                };
                let k = memo.len() as u32;
                memo_put(&mut memo, k, v)?;
            }
            b'q' => {
                let k = take(&mut i, 1)?[0] as u32;
                let v = match st.last() {
                    Some(S::V(v)) => v.clone(),
                    _ => return Err("pickle: put".into()),
                };
                memo_put(&mut memo, k, v)?;
            }
            b'r' => {
                let k = u32::from_le_bytes(take(&mut i, 4)?.try_into().unwrap());
                let v = match st.last() {
                    Some(S::V(v)) => v.clone(),
                    _ => return Err("pickle: put".into()),
                };
                memo_put(&mut memo, k, v)?;
            }
            b'h' => {
                let k = take(&mut i, 1)?[0] as u32;
                let v = memo.get(&k).cloned().ok_or("pickle: memo")?;
                charge(1)?;
                st.push(S::V(v))
            }
            b'j' => {
                let k = u32::from_le_bytes(take(&mut i, 4)?.try_into().unwrap());
                let v = memo.get(&k).cloned().ok_or("pickle: memo")?;
                charge(1)?;
                st.push(S::V(v))
            }
            0x93 => {
                // STACK_GLOBAL: module, name
                let name = pop_v(&mut st)?;
                let module = pop_v(&mut st)?;
                charge(3)?;
                st.push(S::V(Obj::Tuple(Rc::new(vec![
                    Obj::Str(Rc::from("__global__")),
                    module,
                    name,
                ]))));
            }
            b'R' => {
                // REDUCE: callable, args_tuple
                let args = pop_v(&mut st)?;
                let func = pop_v(&mut st)?;
                let is_counter = match (&func, &args) {
                    (Obj::Tuple(g), Obj::Tuple(a)) if g.len() == 3 && a.len() == 1 => {
                        matches!((&g[0], &g[1], &g[2]),
                            (Obj::Str(s0), Obj::Str(s1), Obj::Str(s2))
                            if &**s0 == "__global__" && &**s1 == "collections" && &**s2 == "Counter")
                    }
                    _ => false,
                };
                if !is_counter {
                    return Err("pickle: unsupported REDUCE".into());
                }
                let Obj::Tuple(a) = &args else { unreachable!() };
                match &a[0] {
                    Obj::Dict(items) => {
                        let cloned = items.borrow().clone();
                        charge(cloned.len() * 2 + 1)?;
                        let rc = Rc::new(RefCell::new(cloned));
                        cycles.dicts.push(Rc::downgrade(&rc));
                        st.push(S::V(Obj::Counter(rc)));
                    }
                    _ => return Err("pickle: Counter arg is not dict".into()),
                }
            }
            _ => return Err(format!("pickle: unsupported op 0x{op:02x}")),
        }
    }
}

/// 색인: 법령 → (sha, csig). 판(ver_key)이 다르거나 읽지 못하면 빈 색인(파이썬 run_sem 과 같음).
/// 값이 MEMOIZE 로 공유되어도 여기서는 복사한다(색인은 작다: 법령 수만큼의 짧은 튜플).
#[derive(Debug)]
pub struct Index {
    pub ver: P,
    pub map: indexmap::IndexMap<String, P>,
}

impl Index {
    /// 엄격한 읽기: 파일이 없으면 빈 색인, 손상·판 불일치·모양 오류·중복 열쇠는 오류로 돌려준다 (#22).
    pub fn try_load(path: &Path, ver: &P) -> R<Index> {
        let mut map = indexmap::IndexMap::new();
        let data = match read_capped(path) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Index {
                    ver: ver.clone(),
                    map,
                })
            }
            Err(e) => return Err(format!("rec index {}: {e}", path.display())),
        };
        let p = loads(&data).map_err(|e| format!("rec index {}: {e}", path.display()))?;
        let P::Tuple(t) = p else {
            return Err(format!("rec index {}: 튜플이 아닙니다", path.display()));
        };
        if t.len() != 2 {
            return Err(format!(
                "rec index {}: 원소 {}개 (2개여야 합니다)",
                path.display(),
                t.len()
            ));
        }
        if &t[0] != ver {
            return Err(format!(
                "rec index {}: 판(ver_key)이 다릅니다",
                path.display()
            ));
        }
        let P::Dict(d) = &t[1] else {
            return Err(format!(
                "rec index {}: 두 번째 값이 딕셔너리가 아닙니다",
                path.display()
            ));
        };
        for (k, v) in d {
            let P::Str(k) = k else {
                return Err(format!(
                    "rec index {}: 열쇠가 문자열이 아닙니다",
                    path.display()
                ));
            };
            if map.contains_key(k) {
                return Err(format!("rec index {}: 중복 열쇠 {k:?}", path.display()));
            }
            match v {
                P::Tuple(a) if a.len() == 3 => {}
                _ => {
                    return Err(format!(
                        "rec index {}: {k:?} 값이 3-튜플이 아닙니다",
                        path.display()
                    ))
                }
            }
            map.insert(k.clone(), v.clone());
        }
        Ok(Index {
            ver: ver.clone(),
            map,
        })
    }

    /// 예전 읽기: 읽지 못하면 빈 색인. 손상 사실이 필요한 곳은 `try_load` 을 쓴다.
    pub fn load(path: &Path, ver: &P) -> Index {
        Self::try_load(path, ver).unwrap_or_else(|_| Index {
            ver: ver.clone(),
            map: indexmap::IndexMap::new(),
        })
    }

    pub fn save(&self, path: &Path) -> R<()> {
        let d = P::Dict(
            self.map
                .iter()
                .map(|(k, v)| (P::Str(k.clone()), v.clone()))
                .collect(),
        );
        write_atomic(path, &dumps(&P::Tuple(vec![self.ver.clone(), d])))
    }
}

/// 길이 프레임으로 한 칸을 해시에 넣는다 (#19): 경계 없는 이어붙임은
/// 바이트를 칸 사이로 옮겨도 같은 서명이 되는 과소 무효화다.
fn framed(h: &mut Sha256, tag: &[u8], bytes: &[u8]) {
    h.update((tag.len() as u64).to_le_bytes());
    h.update(tag);
    h.update((bytes.len() as u64).to_le_bytes());
    h.update(bytes);
}

/// 파일 하나(또는 디렉터리 전체)의 종류·이름·내용을 해시에 넣는다 (#19).
///
/// - 없는 경로 / 빈 디렉터리 / 빈 파일은 서로 다른 태그로 구분한다. 예전에는
///   없는 경로와 빈 디렉터리가 경로 글만 해시해 같은 서명이 됐다.
/// - 디렉터리는 상대 경로 집합으로 기록한다. 심볼릭 링크 별칭으로 같은
///   파일에 닿으면 닿은 상대 경로를 전부 집합으로 남기므로, `read_dir`
///   순서나 어느 별칭을 먼저 만났는지에 따라 서명이 달라지지 않으면서
///   파일 이름 교체도 서명에 반영된다. 빈 하위 디렉터리도 남는다.
/// - 있는 경로를 읽지 못하면 오류다: 읽기 실패를 빼면 내용 교체가 서명에
///   반영되지 않아 낡은 레코드 캐시를 재사용한다 (#760 리뷰).
fn hash_path_into(h: &mut Sha256, p: &str) -> Result<(), String> {
    let md = match std::fs::metadata(p) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if std::fs::symlink_metadata(p).is_ok() {
                return Err(format!("{p}: {e}"));
            }
            framed(h, b"path:missing", p.as_bytes());
            return Ok(());
        }
        Err(e) => return Err(format!("{p}: {e}")),
    };
    if md.is_file() {
        let bytes = std::fs::read(p).map_err(|e| format!("{p}: {e}"))?;
        framed(h, b"path:file", p.as_bytes());
        framed(h, b"content", &Sha256::digest(&bytes));
        return Ok(());
    }
    if !md.is_dir() {
        return Err(format!("{p}: 정규 파일이 아닙니다"));
    }
    // 상대 경로(바이트, `/` 구분) 집합으로 모은다. 같은 정규 파일(canonical)에
    // 별칭 여러 개로 닿으면 닿은 상대 경로를 전부 남긴다.
    // (상대 경로, 순환 절단된 조상 별칭이면 그 조상의 상대 경로)
    let mut dirs: std::collections::BTreeSet<(Vec<u8>, Option<Vec<u8>>)> = Default::default();
    let mut files: std::collections::BTreeMap<
        PathBuf,
        (std::collections::BTreeSet<Vec<u8>>, [u8; 32]),
    > = Default::default();
    // (실제 경로, 상대 경로, 조상 canonical 집합) — 별칭 디렉터리는 조상이
    // 아닐 때만 내려가 순환을 끊되, 별칭 이름 자체는 dirs 에 남긴다.
    let root_canon = std::fs::canonicalize(p).map_err(|e| format!("{p}: {e}"))?;
    let mut stack: Vec<(PathBuf, Vec<u8>, Vec<(PathBuf, Vec<u8>)>)> =
        vec![(PathBuf::from(p), Vec::new(), vec![(root_canon, Vec::new())])];
    let mut expansions = 0usize;
    while let Some((dir, rel, ancestors)) = stack.pop() {
        expansions += 1;
        if expansions > 262_144 {
            return Err(format!(
                "{p}: 디렉터리 별칭이 너무 많아 서명을 확정할 수 없습니다"
            ));
        }
        let rd = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut entries: Vec<_> = Vec::new();
        for e in rd {
            entries.push(e.map_err(|e| format!("{}: {e}", dir.display()))?);
        }
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let path = e.path();
            let mut child_rel = rel.clone();
            if !child_rel.is_empty() {
                child_rel.push(b'/');
            }
            child_rel.extend_from_slice(e.file_name().as_encoded_bytes());
            let m = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            if m.is_dir() {
                let canon =
                    std::fs::canonicalize(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                // 조상을 가리키는 별칭은 순환이라 내려가지 않되, 어느 조상을
                // 가리키는지를 기록한다: 빈 디렉터리나 다른 조상 별칭과
                // 같은 서명으로 접히면 안 된다 (PR #114 nb-1).
                match ancestors.iter().find(|(a, _)| *a == canon) {
                    Some((_, ancestor_rel)) => {
                        dirs.insert((child_rel, Some(ancestor_rel.clone())));
                    }
                    None => {
                        dirs.insert((child_rel.clone(), None));
                        let mut next = ancestors.clone();
                        next.push((canon, child_rel.clone()));
                        stack.push((path, child_rel, next));
                    }
                }
            } else if m.is_file() {
                let canon =
                    std::fs::canonicalize(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                match files.get_mut(&canon) {
                    Some((names, _)) => {
                        names.insert(child_rel);
                    }
                    None => {
                        let bytes =
                            std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                        let mut names = std::collections::BTreeSet::new();
                        names.insert(child_rel);
                        files.insert(canon, (names, Sha256::digest(&bytes).into()));
                    }
                }
            } else {
                return Err(format!("{}: 정규 파일이 아닙니다", path.display()));
            }
        }
    }
    framed(h, b"path:dir", p.as_bytes());
    h.update((dirs.len() as u64).to_le_bytes());
    for (rel, ancestor_rel) in &dirs {
        framed(h, b"dir-entry", rel);
        match ancestor_rel {
            Some(a) => framed(h, b"dir-alias-target", a),
            None => framed(h, b"dir-plain", &[]),
        }
    }
    // 파일은 이름 집합 순으로 정렬해 넣는다 (canonical 순서는 기계마다 다를 수 있다).
    let mut file_entries: Vec<&(std::collections::BTreeSet<Vec<u8>>, [u8; 32])> =
        files.values().collect();
    file_entries.sort();
    h.update((file_entries.len() as u64).to_le_bytes());
    for (names, digest) in file_entries {
        h.update((names.len() as u64).to_le_bytes());
        for rel in names {
            framed(h, b"file-entry", rel);
        }
        framed(h, b"content", digest);
    }
    Ok(())
}

/// 레코드 캐시 옵션 서명(앞 16자). `klaw-sem` `rec_opt_sig` 와 같은 해시를 내야 단독 `--rec-dir` 이
/// 쓴 색인 항목을 본 경로가 캐시 히트로 본다 (#22).
///
/// 모든 칸은 유무 태그와 길이 프레임으로 구분한다 (#19): 옵션 부재, 빈 값,
/// 빈 구간만 있는 `--ord-deleg ","`, 없는 파일, 빈 파일이 서로 접히지 않는다.
/// `--knp-keep` 목록 내용도 포함한다: 유지 목록이 바뀌면 법령별 명사구 분석
/// 범위가 달라지는데 예전에는 서명에 없어 낡은 레코드 캐시가 재사용됐다.
#[allow(clippy::too_many_arguments)]
pub fn opt_sig(
    version: &str,
    knp: Option<&str>,
    kiwi_model: Option<&str>,
    kiwi_lib: Option<&str>,
    knp_collect: bool,
    ord_deleg: Option<&str>,
    knp_keep: Option<&str>,
) -> R<String> {
    let mut h = Sha256::new();
    framed(&mut h, b"ver", version.as_bytes());
    match knp {
        None => framed(&mut h, b"knp:absent", &[]),
        Some(p) => {
            framed(&mut h, b"knp:present", p.as_bytes());
            match std::fs::read(p) {
                Ok(bytes) => framed(&mut h, b"content", &Sha256::digest(&bytes)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    // 깨진 심볼릭 링크는 부재가 아니라 설정 오류다 (PR #114 nb-2).
                    if std::fs::symlink_metadata(p).is_ok() {
                        return Err(format!("knp {p}: {e}"));
                    }
                    framed(&mut h, b"content:missing", &[])
                }
                Err(e) => return Err(format!("knp {p}: {e}")),
            }
        }
    }
    for (tag, value) in [
        (b"kiwi-model" as &[u8], kiwi_model),
        (b"kiwi-lib" as &[u8], kiwi_lib),
        (b"knp-keep" as &[u8], knp_keep),
    ] {
        match value {
            None => framed(&mut h, tag, b"absent"),
            Some(p) => {
                framed(&mut h, tag, b"present");
                hash_path_into(&mut h, p)?;
            }
        }
    }
    framed(
        &mut h,
        b"knp-collect",
        if knp_collect { b"1" } else { b"0" },
    );
    match ord_deleg {
        None => framed(&mut h, b"ord-deleg:absent", &[]),
        Some(extra) => {
            let segments: Vec<&str> = extra.split(',').collect();
            framed(
                &mut h,
                b"ord-deleg:present",
                &(segments.len() as u64).to_le_bytes(),
            );
            for seg in segments {
                if seg.is_empty() {
                    framed(&mut h, b"ord-deleg:empty-segment", &[]);
                } else {
                    framed(&mut h, b"ord-deleg:segment", seg.as_bytes());
                    hash_path_into(&mut h, seg)?;
                }
            }
        }
    }
    let d = h.finalize();
    let mut hex = String::with_capacity(16);
    for b in &d[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

/// ver_key JSON(`["VERSION", "REC_VERSION", true]`) → 튜플
pub fn ver_of(s: &str) -> R<P> {
    let v: Value = serde_json::from_str(s).map_err(|e| format!("rec-ver: {e}"))?;
    Ok(P::tuple_of(&v))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        for i in [
            0i64,
            255,
            256,
            65535,
            65536,
            -1,
            -129,
            i32::MAX as i64 + 1,
            i64::MIN,
            i64::MAX,
            -(1 << 40),
        ] {
            let b = dumps(&P::Int(i));
            assert_eq!(loads(&b).unwrap(), P::Int(i), "{i}");
        }
        let v = P::Tuple(vec![
            P::Str("가".repeat(300)),
            P::List(vec![P::None; 2500]),
            P::Dict(vec![(P::Str("a".into()), P::Float(1.5))]),
        ]);
        assert_eq!(loads(&dumps(&v)).unwrap(), v);
    }

    #[test]
    fn names() {
        assert_eq!(
            rec_path(Path::new("d"), "001234"),
            PathBuf::from("d/001234.pkl")
        );
        assert!(rec_path(Path::new("d"), ".x")
            .to_str()
            .unwrap()
            .starts_with("d/h"));
        assert!(rec_path(Path::new("d"), "법")
            .to_str()
            .unwrap()
            .starts_with("d/h"));
    }

    #[test]
    fn write_and_read_rec_roundtrip() {
        let dir = std::env::temp_dir().join(format!("klaw_recpkl_rt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let ver = ver_of(r#"["v1","v2",true]"#).unwrap();
        let law = serde_json::json!({"id": "001234", "sha256": "deadbeef"});
        let csig = P::Tuple(vec![P::Str("fam".into()), P::Int(2)]);
        let st = serde_json::json!({
            "unit": [["text", 3], ["item", 1]],
            "level": [[2, 4]],
            "mod": [["must", 2]],
            "rule": [["R1", 2]],
            "fail": [],
            "tail": [[["a", "b"], 1]],
            "at": [],
            "tags": [],
            "expired": [["norm", 1]],
            "total": 4
        });
        let recs = Records {
            norms: vec![serde_json::json!({
                "fam": "시험법",
                "act": "신고",
                "conds": [["if", "x"], ["unless", "y"]],
                "expired": "20201231"
            })],
            qtys: vec![serde_json::json!({"fam": "시험법", "val": 10})],
            defs: vec![serde_json::json!({"fam": "시험법", "term": "갑"})],
            typing: vec![serde_json::json!({"fam": "시험법", "law_delegates": true})],
            dls: vec![serde_json::json!({"fam": "시험법", "days": 30})],
            qty_dropped: 0,
            local_reserve: indexmap::IndexMap::new(),
        };

        write_rec(&dir, &ver, &law, csig.clone(), &st, &recs).unwrap();
        let got = read_rec(&dir, &ver, &law, &csig)
            .unwrap()
            .expect("cache hit");
        assert_eq!(got.0, st);
        assert_eq!(got.1.norms, recs.norms);
        assert_eq!(got.1.qtys, recs.qtys);
        assert_eq!(got.1.defs, recs.defs);
        assert_eq!(got.1.typing, recs.typing);
        assert_eq!(got.1.dls, recs.dls);

        // 버전·sha·csig 중 하나라도 다르면 None 반환
        let wrong_ver = ver_of(r#"["v1","v2",false]"#).unwrap();
        assert!(read_rec(&dir, &wrong_ver, &law, &csig).unwrap().is_none());
        let wrong_law = serde_json::json!({"id": "001234", "sha256": "cafebabe"});
        assert!(read_rec(&dir, &ver, &wrong_law, &csig).unwrap().is_none());
        let wrong_csig = P::Tuple(vec![P::Str("fam".into()), P::Int(3)]);
        assert!(read_rec(&dir, &ver, &law, &wrong_csig).unwrap().is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #20 nb-2: fams 팬아웃 표지(FAMS_FANOUT_SIG)가 `ctx_sig` 와 `PrecomputedLawCtx::eval_ctx_sig`
    /// 양쪽에 들어가고, 표지 없는 옛 서명으로 쓴 캐시가 새 `ctx_sig` 로는 재사용되지 않는다
    /// (과소 무효화 방지, INV-10 양성/음성).
    #[test]
    fn fams_ctx_sig_carries_marker_and_old_cache_entry_misses_20() {
        let law = serde_json::json!({
            "id": "TERM99", "name": "용어 문서", "kind": "용어", "org": "",
            "doc": "lstrm", "level": 9,
            "fams": ["갑법", "을법", "갑법", ""],
            "articles": [], "sha256": "deadbeef"
        });
        let base8 = |fams: Vec<P>| {
            P::Tuple(vec![
                P::Str("TERM99".into()),
                P::Int(9),
                P::Tuple(vec![]),
                P::Tuple(vec![]),
                P::Tuple(vec![]),
                P::Str("lstrm".into()),
                P::None,
                P::Tuple(fams),
            ])
        };
        let csig = ctx_sig(&law, None, None).unwrap();
        let expect = P::Tuple(vec![
            P::Str("TERM99".into()),
            P::Int(9),
            P::Tuple(vec![]),
            P::Tuple(vec![]),
            P::Tuple(vec![]),
            P::Str("lstrm".into()),
            P::None,
            P::Tuple(vec![P::Str("갑법".into()), P::Str("을법".into())]),
            P::Str(FAMS_FANOUT_SIG.into()),
        ]);
        assert_eq!(
            csig, expect,
            "fams 문서 ctx_sig 는 거른 fams 튜플 뒤에 FAMS_FANOUT_SIG 표지를 달아야 한다"
        );
        let marked = crate::rec::PrecomputedLawCtx::from_law(&law)
            .unwrap()
            .eval_ctx_sig(None, None);
        assert_eq!(
            marked, csig,
            "PrecomputedLawCtx::eval_ctx_sig 도 같은 표지를 달아야 한다"
        );

        // 표지 없는 서명(현재 fams 튜플만)과 pre-PR 원본 서명(중복·빈 원소 그대로, 표지 없음).
        let unmarked = base8(vec![P::Str("갑법".into()), P::Str("을법".into())]);
        let pre_pr = base8(vec![
            P::Str("갑법".into()),
            P::Str("을법".into()),
            P::Str("갑법".into()),
            P::Str("".into()),
        ]);
        assert_ne!(csig, unmarked, "표지가 있어야 서명이 갈린다");
        assert_ne!(csig, pre_pr, "pre-PR 서명과 달라야 한다");

        let dir = std::env::temp_dir().join(format!("klaw_recpkl_fams_sig_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ver = ver_of(r#"["V1","R1",false]"#).unwrap();
        let st = serde_json::json!({
            "unit": [["text", 3]], "level": [], "mod": [], "rule": [], "fail": [],
            "tail": [], "at": [], "tags": [], "expired": [], "total": 1
        });
        let recs = Records {
            norms: vec![serde_json::json!({"fam": "갑법", "act": "지급"})],
            qtys: vec![],
            defs: vec![],
            typing: vec![],
            dls: vec![],
            qty_dropped: 0,
            local_reserve: indexmap::IndexMap::new(),
        };

        // 표지 없는 서명으로 쓴 캐시는 새 ctx_sig 로 미스 → 재분석(과소 무효화 없음).
        write_rec(&dir, &ver, &law, unmarked.clone(), &st, &recs).unwrap();
        assert!(
            read_rec(&dir, &ver, &law, &csig).unwrap().is_none(),
            "표지 없는 구 서명 캐시가 새 ctx_sig 로 재사용되면 안 된다"
        );
        // pre-PR 원본 서명으로 쓴 캐시도 미스.
        write_rec(&dir, &ver, &law, pre_pr.clone(), &st, &recs).unwrap();
        assert!(
            read_rec(&dir, &ver, &law, &csig).unwrap().is_none(),
            "pre-PR 서명 캐시가 새 ctx_sig 로 재사용되면 안 된다"
        );
        // 새 표지 서명으로 쓴 캐시는 히트.
        write_rec(&dir, &ver, &law, csig.clone(), &st, &recs).unwrap();
        assert!(
            read_rec(&dir, &ver, &law, &csig).unwrap().is_some(),
            "새 ctx_sig 캐시는 히트해야 한다"
        );

        // 음성 대조: fams 없는 문서는 종전과 같은 8-튜플(표지 없음) → 과잉 무효화 없음.
        let plain = serde_json::json!({
            "id": "TERM98", "name": "용어 문서", "kind": "용어", "org": "",
            "doc": "lstrm", "level": 9, "articles": [], "sha256": "deadbeef"
        });
        assert_eq!(
            ctx_sig(&plain, None, None).unwrap(),
            P::Tuple(vec![
                P::Str("TERM98".into()),
                P::Int(9),
                P::Tuple(vec![]),
                P::Tuple(vec![]),
                P::Tuple(vec![]),
                P::Str("lstrm".into()),
                P::None,
                P::Tuple(vec![]),
            ]),
            "fams 없는 문서 서명은 그대로여야 한다"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #22: 종료 표지 뒤 잉여 바이트와 스택에 남은 여분 값이 있는 피클은 거부한다.
    #[test]
    fn loads_rejects_trailing_bytes_and_leftover_stack() {
        let good = dumps(&P::Int(7));
        assert_eq!(loads(&good).unwrap(), P::Int(7));
        // 양성: 표준 피클은 통과
        assert_eq!(
            loads(&dumps(&P::Tuple(vec![
                P::Str("a".into()),
                P::List(vec![P::None])
            ])))
            .unwrap(),
            P::Tuple(vec![P::Str("a".into()), P::List(vec![P::None])])
        );
        // 음성: 종료 표지 뒤 쓰레기
        let mut junk = good.clone();
        junk.extend_from_slice(b"junk");
        assert!(loads(&junk).unwrap_err().contains("잉여"));
        // 음성: 피클 두 개를 붙인 파일
        let mut two = good.clone();
        two.extend_from_slice(&good);
        assert!(loads(&two).unwrap_err().contains("잉여"));
        // 음성: `.` 앞에 값이 둘 남은 스택
        let mut stacked = vec![0x80, 4, b'K', 1, b'K', 2];
        stacked.push(b'.');
        assert!(loads(&stacked).unwrap_err().contains("여분"));
    }

    /// #22: st 복원에서 중복 열쇠는 뒤엣것이 덮지 않고 오류다.
    #[test]
    fn st_from_pickle_rejects_duplicate_and_non_string_keys() {
        let good = P::Dict(vec![
            (P::Str("a".into()), P::Int(1)),
            (P::Str("b".into()), P::Int(2)),
        ]);
        assert_eq!(
            st_from_pickle(&good).unwrap(),
            serde_json::json!({"a": 1, "b": 2})
        );
        let dup = P::Dict(vec![
            (P::Str("a".into()), P::Int(1)),
            (P::Str("a".into()), P::Int(2)),
        ]);
        assert!(st_from_pickle(&dup).unwrap_err().contains("중복"));
        let int_key = P::Dict(vec![
            (P::Int(1), P::Int(1)),
            (P::Str("1".into()), P::Int(2)),
        ]);
        assert!(st_from_pickle(&int_key).unwrap_err().contains("str"));
    }

    /// #22: 색인 읽기는 손상·판 불일치·모양 오류를 빈 색인과 구분해 오류로 낸다.
    #[test]
    fn index_try_load_reports_corruption_and_version_mismatch() {
        let dir = std::env::temp_dir().join(format!("klaw_recpkl_idx_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ver = ver_of(r#"["v1","rec",true]"#).unwrap();
        let other = ver_of(r#"["v2","rec",true]"#).unwrap();
        let path = dir.join("_rec_index.pkl");
        // 양성: 파일이 없으면 빈 색인
        let empty = Index::try_load(&path, &ver).unwrap();
        assert!(empty.map.is_empty());
        // 양성: 저장한 색인 재읽기
        let mut idx = Index {
            ver: ver.clone(),
            map: indexmap::IndexMap::new(),
        };
        idx.map.insert(
            "L1".into(),
            P::Tuple(vec![
                P::Str("sha".into()),
                P::Str("cs".into()),
                P::Str("sig".into()),
            ]),
        );
        idx.save(&path).unwrap();
        assert_eq!(
            Index::try_load(&path, &ver).unwrap().map.get("L1"),
            idx.map.get("L1")
        );
        // 음성: 판 불일치
        assert!(Index::try_load(&path, &other).unwrap_err().contains("판"));
        // 음성: 모양 오류(값이 3-튜플 아님)
        let bad_shape = Index {
            ver: ver.clone(),
            map: {
                let mut m = indexmap::IndexMap::new();
                m.insert("L1".into(), P::Str("x".into()));
                m
            },
        };
        bad_shape.save(&path).unwrap();
        assert!(Index::try_load(&path, &ver).unwrap_err().contains("3-튜플"));
        // 음성: 손상 파일
        std::fs::write(&path, b"garbage").unwrap();
        assert!(Index::try_load(&path, &ver).is_err());
        // 예전 읽기는 빈 색인으로 폴백한다
        assert!(Index::load(&path, &ver).map.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
