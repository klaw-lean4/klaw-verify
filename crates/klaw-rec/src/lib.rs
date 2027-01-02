//! klaw-rec: `ksem/ksemcheck.py` 의 레코드 추출(`_worker` 가 문장 분석 뒤에 하는 일)을 Rust 로 옮긴 것.
//!
//! 입력은 파이썬(또는 문장 파서 포팅)이 쓴 `OUT/sem/<law_id>.jsonl`(첫 줄 `_meta`, 그다음 IR 한 줄씩)과
//! 법령 dict, 위임 사슬(`delegation_chains`), 명사구 층 표(`knp.analyze` 결과)다.
//! 법령마다 `(st, recs)` 를 내고, 샤드 줄(`{norm,qty,def,dl}-NN.jsonl`)을 `run_sem.absorb` 와 같은 바이트로 쓴다.

pub mod pyre;
pub mod qty;
pub mod rec;
pub mod recpkl;
pub mod segpack;
pub mod stats;
pub mod text;
pub mod util;

use md5::{Digest, Md5};
use rec::{law_ctx, KnpTable, LawKnpSig, Records};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicU64, Ordering};
use util::*;

static READ_SEM_OPENS: AtomicU64 = AtomicU64::new(0);

pub fn read_sem_open_count() -> u64 {
    READ_SEM_OPENS.load(Ordering::Relaxed)
}

pub fn reset_read_sem_open_count() {
    READ_SEM_OPENS.store(0, Ordering::Relaxed);
}

pub const NSHARD: u32 = 64;

/// `shard_of(key)`: `int(md5(key).hexdigest()[:8], 16) % NSHARD`
pub fn shard_of(key: &str) -> u32 {
    let d = Md5::digest(key.as_bytes());
    let v = u32::from_be_bytes([d[0], d[1], d[2], d[3]]);
    v % NSHARD
}

/// 규범·수치(Norm·Qty) 샤드 열쇠에 쓰는 fam: 자치법규의 `fam@지자체명`
/// 접미를 첫 `@` 앞 base fam 으로 접어 국가법령과 같은 샤드로 모은다 (verify#3 M1).
/// 소비자 `klaw-norm` 의 `fam_group_key` 와 같은 기준이다: 기관명 앞뒤 공백을 벗긴 뒤
/// 빈 base·빈 지자체 접미를 거부한다(fail-closed, verify#104 2차 validNB-2).
pub fn fam_shard_base(fam: &str) -> &str {
    let base = match fam.split_once('@') {
        Some((base, org)) => {
            assert!(
                !org.trim().is_empty(),
                "fam 지자체 접미가 비어 있다: {fam:?}"
            );
            base
        }
        None => fam,
    };
    assert!(!base.is_empty(), "fam 이 비어 있다: {fam:?}");
    base
}

/// def·dl 레코드의 자치법규 표지(`ordinance: true`)를 읽는다 (verify#3 M1, blk-1).
/// 표지가 없는 레코드(국가법령·행정규칙·학칙, 표지 도입 전 레코드)는 거짓으로 보고 `fam@기관` 격리를 지킨다.
/// 표지가 있으면 반드시 불리언이어야 한다(엄격 타이핑).
pub fn record_ordinance(v: &Value) -> bool {
    match v.get("ordinance") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(x) => panic!("키 \"ordinance\" 가 불리언이 아니다: {x}"),
    }
}

/// def·dl 샤드 열쇠에 쓰는 fam: 자치법규(`ordinance`) 레코드만 `fam@지자체명` 접미를 base fam 으로
/// 접고, 행정규칙(`부모법률명@부처`)·학칙처럼 자치법규가 아닌 `@기관` fam 은 기관명 앞뒤 공백만 벗긴
/// `fam@기관` 으로 유지해 격리를 지킨다. 소비자 `klaw-norm` 의 def·dl 그룹 열쇠
/// (`fam_group_key_ordinance`)와 같은 기준·같은 열쇠 모양이며, 공백 변형 레코드도 같은 샤드로 모인다
/// (verify#104 2차 validNB-2). 빈 base·빈 접미는 거부한다(fail-closed).
pub fn fam_shard_base_ordinance(fam: &str, ordinance: bool) -> String {
    let base = fam_shard_base(fam);
    if ordinance {
        base.to_string()
    } else {
        match fam.split_once('@') {
            Some((base, org)) => format!("{base}@{}", org.trim()),
            None => fam.to_string(),
        }
    }
}

/// `_dumps_bytes_line(obj)` (orjson: 빈칸 없는 구분자, 비 ASCII 그대로, 제어 문자만 이스케이프 — serde_json 과 같다)
pub fn dumps_line(v: &Value) -> Vec<u8> {
    let mut b = serde_json::to_vec(v).expect("json");
    b.push(b'\n');
    b
}

pub struct LawOut {
    pub id: Value,
    pub st: Option<Value>,
    pub recs: Option<Records>,
    pub err: Option<String>,
}

impl LawOut {
    /// 오류 행은 `recs` 를 `null` 로 낸다: 정상 0건 법령(`[[],[],[],[],[]]`)과 모양으로 구분된다 (#22).
    /// `qty_dropped`·`local_reserve` 는 `st` 안에만 있으면 `recs` 만 읽는 소비자가 잃으므로 줄에도 싣는다.
    pub fn to_json(&self) -> Value {
        match &self.recs {
            Some(r) => json!({
                "id": self.id,
                "st": self.st,
                "recs": [r.norms, r.qtys, r.defs, r.typing, r.dls],
                "qty_dropped": r.qty_dropped,
                "local_reserve": Value::Object(r.local_reserve.iter().map(|(k, &v)| (k.clone(), json!(v))).collect()),
                "err": self.err
            }),
            None => {
                json!({"id": self.id, "st": self.st, "recs": Value::Null, "qty_dropped": Value::Null, "local_reserve": Value::Null, "err": self.err})
            }
        }
    }
}

/// 법령 id 를 파일 이름으로 쓸 수 있는지. 쓸 수 없으면 sem 캐시 경로가 폴더 밖을 가리킬 수 있다(#742).
/// `recpkl::rec_path` 도 같은 판정을 쓴다(그쪽은 못 쓰는 id 를 sha256 이름으로 바꾼다).
pub fn safe_law_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 120
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
        && !id.starts_with('.')
        && id != ".."
}

/// sem 캐시 읽기. 다음이 하나라도 어긋나면 오류다(#742·#22).
/// - 첫 줄 `_meta` 가 `true` (참값 `1`·`"x"` 는 받지 않는다)
/// - 법령의 `sha256` 이 있고 `_meta.sha256` 과 같다 (없는 법령은 다른 법령의 캐시를 받아들이지 않는다)
/// - `_meta.version` 이 `--sem-version` 과 같다
/// - `_meta.rows` 가 정수이고 줄 경계로 끝난 본문 줄 수와 같다 (잘린 캐시를 거부한다, klaw-sem `read_cache_state` 와 같은 기준)
/// - `_meta.rows_sha256` 이 본문 행 줄 바이트의 내용 해시와 같다 (같은 행 수 교체 캐시 거부, #19)
/// - `_meta.ast` 가 `law_input_sig(law)` 와 같다 (다른 입력의 캐시를 거부한다)
/// - `volatile` 표지가 켜졌는데 조문 색인(`arts`)이 없는 옛 캐시가 아니다
pub fn read_sem(path: &std::path::Path, law: &Value, version: &str) -> R<Vec<Value>> {
    READ_SEM_OPENS.fetch_add(1, Ordering::Relaxed);
    let f = std::fs::File::open(path).map_err(|e| format!("sem cache {}: {e}", path.display()))?;
    let mut rd = BufReader::new(f);
    let mut line = Vec::new();
    let n = rd
        .read_until(b'\n', &mut line)
        .map_err(|e| format!("sem cache {}: {e}", path.display()))?;
    if n == 0 {
        return Err(format!("sem cache {}: 비어 있습니다", path.display()));
    }
    if line.last() != Some(&b'\n') {
        return Err(format!(
            "sem cache {}: 메타 줄이 줄 경계에서 끝나지 않은 잘린 파일입니다",
            path.display()
        ));
    }
    let meta: Value =
        serde_json::from_slice(&line).map_err(|e| format!("sem meta {}: {e}", path.display()))?;
    match meta.get("_meta") {
        Some(Value::Bool(true)) => {}
        _ => {
            return Err(format!(
                "sem cache {}: 첫 줄 _meta 가 true 가 아닙니다",
                path.display()
            ))
        }
    }
    let sha = match law.get("sha256") {
        Some(Value::String(s)) if !s.is_empty() => s,
        _ => return Err("sem cache: 법령에 sha256 이 없어 캐시를 대조할 수 없습니다".into()),
    };
    match meta.get("sha256") {
        Some(Value::String(m)) if m == sha => {}
        Some(_) => return Err("sem cache: sha256 mismatch".into()),
        None => {
            return Err(format!(
                "sem cache {}: _meta 에 sha256 이 없습니다",
                path.display()
            ))
        }
    }
    match meta.get("version") {
        Some(Value::String(v)) if v == version => {}
        Some(Value::String(v)) => {
            return Err(format!("sem cache: version mismatch ({v} != {version})"))
        }
        Some(_) => return Err("sem cache: version 이 문자열이 아닙니다".into()),
        None => {
            return Err(format!(
                "sem cache {}: _meta 에 version 이 없습니다",
                path.display()
            ))
        }
    }
    let expect_rows = match meta.get("rows").and_then(|v| v.as_u64()) {
        Some(n) => n,
        None => {
            return Err(format!(
                "sem cache {}: _meta 에 rows(행 수)가 없거나 음이 아닌 정수가 아닙니다",
                path.display()
            ))
        }
    };
    let sig = util::law_input_sig(law);
    match meta.get("ast") {
        Some(Value::String(a)) if *a == sig => {}
        Some(Value::String(a)) => return Err(format!("sem cache: ast mismatch ({a} != {sig})")),
        Some(_) => return Err("sem cache: _meta.ast 가 문자열이 아닙니다".into()),
        None => {
            return Err(format!(
                "sem cache {}: _meta 에 ast 가 없습니다",
                path.display()
            ))
        }
    }
    if util::flag_on(meta.get("volatile")) && meta.get("arts").and_then(|v| v.as_array()).is_none()
    {
        return Err(format!(
            "sem cache {}: volatile 캐시이며 조문 색인(arts)이 없어 재사용할 수 없습니다",
            path.display()
        ));
    }
    // arts 색인이 있으면 항목별 행 수 합이 rows 와 맞아야 한다. 빈 색인(`arts: []`)이나
    // 잘린 색인으로 행이 있는 캐시를 통과시키지 않는다 (#22 리뷰, 생산자 sem_law_incremental 과 같은 계약).
    if let Some(arts) = meta.get("arts") {
        let arts = arts.as_array().ok_or_else(|| {
            format!(
                "sem cache {}: _meta.arts 가 목록이 아닙니다",
                path.display()
            )
        })?;
        let mut sum: u64 = 0;
        for entry in arts {
            let cnt = entry
                .as_array()
                .and_then(|a| a.get(5))
                .and_then(|v| v.as_u64())
                .ok_or_else(|| {
                    format!(
                        "sem cache {}: _meta.arts 항목 모양이 어긋납니다",
                        path.display()
                    )
                })?;
            sum = sum.checked_add(cnt).ok_or_else(|| {
                format!(
                    "sem cache {}: _meta.arts 행 수 합이 넘칩니다",
                    path.display()
                )
            })?;
        }
        if sum != expect_rows {
            return Err(format!(
                "sem cache {}: arts 색인 행 수 합({sum})이 rows({expect_rows})와 다릅니다",
                path.display()
            ));
        }
    }
    let mut res = vec![];
    let mut rows_sha = util::SemRowsSha256::new();
    loop {
        line.clear();
        let n = rd
            .read_until(b'\n', &mut line)
            .map_err(|e| format!("sem cache {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        if line.last() != Some(&b'\n') {
            return Err(format!(
                "sem cache {}:{}: 줄 경계에서 잘린 캐시입니다",
                path.display(),
                res.len() + 2
            ));
        }
        rows_sha.update_line(&line);
        res.push(
            serde_json::from_slice(&line)
                .map_err(|e| format!("sem row {}:{}: {e}", path.display(), res.len() + 2))?,
        );
    }
    if res.len() as u64 != expect_rows {
        return Err(format!(
            "sem cache {}: 행 수 불일치 (_meta.rows={expect_rows}, 실제={})",
            path.display(),
            res.len()
        ));
    }
    // 행 내용 해시가 없거나 어긋나면 같은 행 수로 교체된 캐시로 보고 거부한다 (#19).
    match meta.get("rows_sha256") {
        Some(Value::String(expect)) if *expect == rows_sha.finish_hex() => {}
        Some(Value::String(_)) => {
            return Err(format!(
                "sem cache {}: rows_sha256 불일치 (행 내용 교체 의심)",
                path.display()
            ))
        }
        Some(_) => return Err("sem cache: _meta.rows_sha256 이 문자열이 아닙니다".into()),
        None => {
            return Err(format!(
                "sem cache {}: _meta 에 rows_sha256(행 내용 해시)이 없습니다",
                path.display()
            ))
        }
    }
    Ok(res)
}

/// `_worker` 의 sem 뒤 부분: law_ctx → law_records → _stats (+ qty_drop)
pub fn process_rows(
    law: &Value,
    res: &[Value],
    chains: Option<&serde_json::Map<String, Value>>,
    knp: Option<&KnpTable>,
    ord_deleg: Option<&std::sync::Arc<rec::OrdDeleg>>,
) -> R<(Value, Records)> {
    let (st, recs, _) = process_rows_with_knp_sig(law, res, chains, knp, ord_deleg)?;
    Ok((st, recs))
}

/// `process_rows` 와 동일하되 법령별 고유 명사구 질의 목록 `NP_queries(L)` 및 결과 해시 `knp_res_hash(L)` 을 함께 반환한다 (#36).
pub fn process_rows_with_knp_sig(
    law: &Value,
    res: &[Value],
    chains: Option<&serde_json::Map<String, Value>>,
    knp: Option<&KnpTable>,
    ord_deleg: Option<&std::sync::Arc<rec::OrdDeleg>>,
) -> R<(Value, Records, LawKnpSig)> {
    let ctx = law_ctx(law, chains, ord_deleg)?;
    let (recs, knp_sig) = rec::law_records_with_knp_sig(law, res, &ctx, knp)?;
    let st = stats::stats(law, res, ctx.level, &recs)?;
    Ok((st, recs, knp_sig))
}

pub fn process_law(
    law: &Value,
    sem_dir: &std::path::Path,
    version: &str,
    chains: Option<&serde_json::Map<String, Value>>,
    knp: Option<&KnpTable>,
    ord_deleg: Option<&std::sync::Arc<rec::OrdDeleg>>,
) -> LawOut {
    let id = law.get("id").cloned().unwrap_or(Value::Null);
    let lid = text::py_str(&id);
    // id 를 그대로 파일 이름에 넣으면 `../` 나 절대 경로가 sem 폴더 밖을 가리킨다. 없거나 참거짓 값이면
    // `None.jsonl`·`True.jsonl` 같은 엉뚱한 이름을 찾는다(#742).
    let lid = match &id {
        Value::String(s) if safe_law_id(s) => s.clone(),
        _ => {
            return LawOut {
                id,
                st: None,
                recs: None,
                err: Some(format!(
                    "sem cache: 법령 id 를 파일 이름으로 쓸 수 없습니다: {lid:?}"
                )),
            };
        }
    };
    let path = sem_dir.join(format!("{lid}.jsonl"));
    let r = read_sem(&path, law, version)
        .and_then(|res| process_rows(law, &res, chains, knp, ord_deleg));
    match r {
        Ok((st, recs)) => LawOut {
            id,
            st: Some(st),
            recs: Some(recs),
            err: None,
        },
        Err(e) => LawOut {
            id,
            st: None,
            recs: None,
            err: Some(e),
        },
    }
}

/// `absorb` 가 쓰는 샤드 줄: (종류, 샤드 번호, 바이트) 를 norms → qtys → defs → dls 순서로.
/// 효력 기한이 지난 조항(#214): 규범은 표지를 단 채 보내고, 수치·정의·기한은 여기서 뺀다.
pub fn shard_lines(r: &Records) -> R<Vec<(&'static str, u32, Vec<u8>)>> {
    let mut out = vec![];
    let g = |v: &Value, k: &str| -> R<String> { Ok(text::py_str(req(v, k)?)) };
    for n in &r.norms {
        let fam = g(n, "fam")?;
        out.push((
            "norm",
            shard_of(&format!(
                "{}|{}|{}",
                fam_shard_base(&fam),
                g(n, "subj")?,
                g(n, "act")?
            )),
            dumps_line(n),
        ));
    }
    // 효력 기한 칸의 '존재'가 아니라 값을 본다: `expired: false`·`null`·`0` 은 만료가 아니다(#742).
    for q in &r.qtys {
        if !flag_on(q.get("expired")) {
            let fam = g(q, "fam")?;
            out.push((
                "qty",
                shard_of(&format!(
                    "{}|{}|{}|{}",
                    fam_shard_base(&fam),
                    g(q, "subj")?,
                    g(q, "act")?,
                    g(q, "kind")?
                )),
                dumps_line(q),
            ));
        }
    }
    for d in &r.defs {
        if !flag_on(d.get("expired")) {
            let fam = g(d, "fam")?;
            let base = fam_shard_base_ordinance(&fam, record_ordinance(d));
            out.push((
                "def",
                shard_of(&format!("{}|{}", base, g(d, "term")?)),
                dumps_line(d),
            ));
        }
    }
    for d in &r.dls {
        if !flag_on(d.get("expired")) {
            let fam = g(d, "fam")?;
            let base = fam_shard_base_ordinance(&fam, record_ordinance(d));
            out.push(("dl", shard_of(&base), dumps_line(d)));
        }
    }
    Ok(out)
}

/// knp 표 읽기: 줄마다 `{"text","ok","truncated","heads","keys"}`.
/// 칸의 형을 가리지 않는다: `heads`·`keys` 는 목록, `ok`·`truncated` 는 참거짓이어야 하고(둘 다 꼭 있어야 한다),
/// 같은 `text` 가 두 번 나오면 오류다. 예전에는 `heads` 가 목록이 아니면 빈 목록으로 접고, `ok: "false"` 를 참으로,
/// `truncated` 를 아무 형이나 받아 레코드에 그대로 실었고, 같은 text 는 마지막 줄이 조용히 이겼다(#742).
pub fn read_knp(path: &std::path::Path) -> R<KnpTable> {
    let f = std::fs::File::open(path).map_err(|e| format!("knp {}: {e}", path.display()))?;
    let mut t = std::collections::HashMap::new();
    for (n, l) in BufReader::new(f).lines().enumerate() {
        let at = format!("knp {}:{}", path.display(), n + 1);
        let l = l.map_err(|e| format!("{at}: {e}"))?;
        if l.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(&l).map_err(|e| format!("{at}: {e}"))?;
        let strs = |x: &Value, k: &str| -> R<Vec<String>> {
            x.as_array()
                .ok_or_else(|| format!("{at}: {k} 가 목록이 아닙니다"))?
                .iter()
                .map(|y| {
                    as_s(y)
                        .map(|z| z.to_string())
                        .map_err(|e| format!("{at}: {k}: {e}"))
                })
                .collect()
        };
        let text = match v.get("text") {
            Some(Value::String(s)) => s.clone(),
            Some(_) => return Err(format!("{at}: text 가 문자열이 아닙니다")),
            None => return Err(format!("{at}: text 가 없습니다")),
        };
        let ok = match v.get("ok") {
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(format!("{at}: ok 가 참거짓이 아닙니다")),
            None => return Err(format!("{at}: ok 가 없습니다")),
        };
        let truncated = match v.get("truncated") {
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(format!("{at}: truncated 가 참거짓이 아닙니다")),
            None => return Err(format!("{at}: truncated 가 없습니다")),
        };
        let heads = match v.get("heads") {
            Some(Value::Array(a)) => a.iter().map(|h| strs(h, "heads")).collect::<R<Vec<_>>>()?,
            Some(_) => return Err(format!("{at}: heads 가 목록이 아닙니다")),
            None => vec![],
        };
        let keys = match v.get("keys") {
            Some(k) => strs(k, "keys")?,
            None => vec![],
        };
        if t.contains_key(&text) {
            return Err(format!("{at}: 같은 text 가 두 번 나옵니다: {text:?}"));
        }
        t.insert(
            text,
            rec::Knp {
                ok,
                truncated: Value::Bool(truncated),
                heads,
                keys,
            },
        );
    }
    Ok(KnpTable::from_table(t))
}

/// `--kiwi-model DIR` (와 `--kiwi-lib FILE`): 명사구 층을 표 없이 그 자리에서 klaw-knp(libkiwi)로 분석한다.
/// `--knp-templates FILE` 은 분석한 글의 템플릿을, `--knp-keep IDS.json`(법령 id 목록)이 있으면 그 법령의 글만 쓴다.
pub fn live_knp<S: std::hash::BuildHasher>(
    opt: &std::collections::HashMap<String, String, S>,
) -> Result<Option<KnpTable>, String> {
    let Some(model) = opt.get("kiwi-model") else {
        return Ok(None);
    };
    let an = klaw_knp::Analyzer::load(opt.get("kiwi-lib").map(|s| s.as_str()), Some(model))?;
    let keep = match opt.get("knp-keep") {
        Some(p) => {
            let v: Vec<String> = serde_json::from_reader(std::io::BufReader::new(
                std::fs::File::open(p).map_err(|e| format!("knp-keep: {e}"))?,
            ))
            .map_err(|e| format!("knp-keep: {e}"))?;
            Some(v.into_iter().collect())
        }
        None => None,
    };
    Ok(Some(KnpTable::live(
        an,
        opt.contains_key("knp-templates"),
        keep,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("klaw_rec_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sem_file(dir: &std::path::Path, meta: &Value, rows: &[Value]) -> std::path::PathBuf {
        let p = dir.join("L1.jsonl");
        // 생산자처럼 행 내용 해시를 싣는다. 메타에 이미 있으면 그대로 둬
        // 변조 시험(옛 해시 + 교체된 행)을 만들 수 있게 한다 (#19).
        let mut meta = meta.clone();
        if meta.get("rows_sha256").is_none() {
            let lines: Vec<String> = rows
                .iter()
                .map(|r| format!("{}\n", serde_json::to_string(r).unwrap()))
                .collect();
            meta["rows_sha256"] = json!(util::sem_rows_sha256(lines.iter().map(|l| l.as_bytes())));
        }
        let mut s = String::new();
        s.push_str(&serde_json::to_string(&meta).unwrap());
        s.push('\n');
        for r in rows {
            s.push_str(&serde_json::to_string(r).unwrap());
            s.push('\n');
        }
        std::fs::write(&p, s).unwrap();
        p
    }

    fn law_with_sha() -> Value {
        json!({"id": "L1", "name": "시험법", "kind": "법률", "org": "", "sha256": "abc"})
    }

    fn sem_row() -> Value {
        json!({"ok": true, "unit": "para", "art": 1000, "para": 1, "item": 0, "sent": 0, "role": "main",
               "text": "신청인은 신청해야 한다.", "refs": [], "readings": 1,
               "ir": [{"mod": "OBL", "subj": "신청인", "act": "신청", "obj": "", "args": [], "conds": [], "excs": []}]})
    }

    #[test]
    fn safe_law_id_rejects_path_shaped_names() {
        for ok in ["L001", "000001", "a.b-c_1", "ORD-2024-1"] {
            assert!(safe_law_id(ok), "{ok}");
        }
        for bad in [
            "",
            "../x",
            "a/b",
            "/abs",
            "..",
            ".hidden",
            "a b",
            "x\ny",
            "가나다",
        ] {
            assert!(!safe_law_id(bad), "{bad}");
        }
        assert!(safe_law_id(&"a".repeat(120)));
        assert!(!safe_law_id(&"a".repeat(121)));
    }

    fn sem_meta(law: &Value, version: &str, rows: u64) -> Value {
        json!({"_meta": true, "sha256": law.get("sha256").cloned().unwrap_or(Value::Null), "version": version,
               "ast": util::law_input_sig(law), "rows": rows})
    }

    #[test]
    fn read_sem_requires_true_meta_and_matching_sha_and_version() {
        let d = tmp("read_sem");
        let law = law_with_sha();
        // `1` 은 참값이지만 `_meta` 로는 받지 않는다
        let mut m = sem_meta(&law, "v1", 1);
        m["_meta"] = json!(1);
        let p = sem_file(&d, &m, &[sem_row()]);
        assert!(read_sem(&p, &law, "v1").unwrap_err().contains("_meta"));
        m["_meta"] = json!("x");
        let p = sem_file(&d, &m, &[sem_row()]);
        assert!(read_sem(&p, &law, "v1").unwrap_err().contains("_meta"));
        // 해시가 다르면 오류
        let mut m = sem_meta(&law, "v1", 1);
        m["sha256"] = json!("zzz");
        let p = sem_file(&d, &m, &[sem_row()]);
        assert!(read_sem(&p, &law, "v1").unwrap_err().contains("sha256"));
        // 버전이 다르면 오류
        let p = sem_file(&d, &sem_meta(&law, "v2", 1), &[sem_row()]);
        assert!(read_sem(&p, &law, "v1").unwrap_err().contains("version"));
        // 버전이 없어도 오류
        let mut m = sem_meta(&law, "v1", 1);
        m.as_object_mut().unwrap().remove("version");
        let p = sem_file(&d, &m, &[sem_row()]);
        assert!(read_sem(&p, &law, "v1").unwrap_err().contains("version"));
        // 해시가 없는 법령은 다른 법령의 캐시를 받아들이지 않는다
        let p = sem_file(&d, &sem_meta(&law, "v1", 1), &[sem_row()]);
        let no_sha = json!({"id": "L1", "name": "시험법", "kind": "법률"});
        assert!(read_sem(&p, &no_sha, "v1").unwrap_err().contains("sha256"));
        // 빈 파일
        let empty = d.join("empty.jsonl");
        std::fs::write(&empty, b"").unwrap();
        assert!(read_sem(&empty, &law, "v1").unwrap_err().contains("비어"));
        // 맞는 캐시
        assert_eq!(read_sem(&p, &law, "v1").unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn read_sem_rejects_truncated_volatile_and_other_input_caches() {
        let d = tmp("read_sem_strict");
        let law = law_with_sha();
        let good = sem_meta(&law, "v1", 1);
        // 양성: rows·ast 가 맞는 캐시는 읽는다
        let p = sem_file(&d, &good, &[sem_row()]);
        assert_eq!(read_sem(&p, &law, "v1").unwrap().len(), 1);

        // 음성: rows 가 없다
        let mut m = good.clone();
        m.as_object_mut().unwrap().remove("rows");
        let p = sem_file(&d, &m, &[sem_row()]);
        assert!(err_of(read_sem(&p, &law, "v1")).contains("rows"));
        let mut m = good.clone();
        m["rows"] = json!("1");
        let p = sem_file(&d, &m, &[sem_row()]);
        assert!(err_of(read_sem(&p, &law, "v1")).contains("rows"));

        // 음성: rows: 100 인데 2줄만 남은 캐시
        let p = sem_file(&d, &sem_meta(&law, "v1", 100), &[sem_row(), sem_row()]);
        assert!(err_of(read_sem(&p, &law, "v1")).contains("행 수"));

        // 음성: 마지막 줄이 줄 경계에서 잘린 캐시
        let p = d.join("trunc.jsonl");
        let body = format!(
            "{}\n{}",
            serde_json::to_string(&good).unwrap(),
            &serde_json::to_string(&sem_row()).unwrap()[..20]
        );
        std::fs::write(&p, body).unwrap();
        assert!(err_of(read_sem(&p, &law, "v1")).contains("잘린"));

        // 음성: ast 가 다른(다른 입력의) 캐시
        let mut m = good.clone();
        m["ast"] = json!("0000000000000000");
        let p = sem_file(&d, &m, &[sem_row()]);
        assert!(err_of(read_sem(&p, &law, "v1")).contains("ast"));
        let mut m = good.clone();
        m.as_object_mut().unwrap().remove("ast");
        let p = sem_file(&d, &m, &[sem_row()]);
        assert!(err_of(read_sem(&p, &law, "v1")).contains("ast"));

        // 음성: volatile 표지가 켜졌는데 arts 색인이 없는 옛 캐시
        let mut m = good.clone();
        m["volatile"] = json!(true);
        let p = sem_file(&d, &m, &[sem_row()]);
        assert!(err_of(read_sem(&p, &law, "v1")).contains("volatile"));
        // 양성: volatile 이어도 ast·arts 색인(행 수 합 = rows)이 있는 현행 캐시는 읽는다
        let mut m = good.clone();
        m["volatile"] = json!(true);
        m["arts"] = json!([[0, 1000, "cs", "ss", false, 1]]);
        let p = sem_file(&d, &m, &[sem_row()]);
        assert_eq!(read_sem(&p, &law, "v1").unwrap().len(), 1);
        // 음성: 행이 있는데 arts 색인이 비었거나 행 수 합이 rows 와 다르면 거부한다
        for arts in [
            json!([]),
            json!([[0, 1000, "cs", "ss", false, 0]]),
            json!([["x"]]),
        ] {
            let mut m = good.clone();
            m["volatile"] = json!(true);
            m["arts"] = arts;
            let p = sem_file(&d, &m, &[sem_row()]);
            assert!(
                err_of(read_sem(&p, &law, "v1")).contains("arts"),
                "{}",
                m["arts"]
            );
        }
        // 음성 (#19): 같은 행 수로 다른 행으로 교체하면 rows_sha256 이 어긋난다
        let orig_line = format!("{}\n", serde_json::to_string(&sem_row()).unwrap());
        let mut m = good.clone();
        m["rows_sha256"] = json!(util::sem_rows_sha256([orig_line.as_bytes()]));
        let mut tampered = sem_row();
        tampered["text"] = json!("다른 법령의 행이다.");
        let p = sem_file(&d, &m, &[tampered]);
        assert!(
            err_of(read_sem(&p, &law, "v1")).contains("rows_sha256"),
            "같은 행 수 교체 캐시를 받아들이면 안 됨"
        );
        // 양성 대조: 원래 행이면 같은 해시로 읽는다
        let p = sem_file(&d, &m, &[sem_row()]);
        assert_eq!(read_sem(&p, &law, "v1").unwrap().len(), 1);
        // 음성 (#19): rows_sha256 이 없는 옛 캐시는 행 수만으로 믿지 않는다
        let p = d.join("no_hash.jsonl");
        std::fs::write(
            &p,
            format!(
                "{}\n{}\n",
                serde_json::to_string(&good).unwrap(),
                serde_json::to_string(&sem_row()).unwrap()
            ),
        )
        .unwrap();
        assert!(err_of(read_sem(&p, &law, "v1")).contains("rows_sha256"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn process_law_rejects_ids_that_escape_the_sem_dir() {
        let d = tmp("escape");
        // sem 폴더 밖에 캐시를 두고 `../` 로 읽히는지 본다
        let outside = d.join("outside.jsonl");
        let body = format!(
            "{}\n{}\n",
            serde_json::to_string(&json!({"_meta": true, "sha256": "abc", "version": "v1"}))
                .unwrap(),
            serde_json::to_string(&sem_row()).unwrap()
        );
        std::fs::write(&d.join("x.jsonl"), body).unwrap();
        std::fs::create_dir_all(d.join("sem")).unwrap();
        std::fs::copy(&d.join("x.jsonl"), &outside).unwrap();
        for id in [
            json!("../outside"),
            json!("/etc/passwd"),
            Value::Null,
            json!(true),
        ] {
            let law = json!({"id": id, "name": "시험법", "kind": "법률", "sha256": "abc"});
            let o = process_law(&law, &d.join("sem"), "v1", None, None, None);
            let e = o.err.unwrap_or_default();
            assert!(e.contains("파일 이름으로 쓸 수 없습니다"), "{id}: {e}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    fn err_of<T>(r: R<T>) -> String {
        match r {
            Ok(_) => panic!("오류여야 합니다"),
            Err(e) => e,
        }
    }

    #[test]
    fn read_knp_checks_types_and_duplicates() {
        let d = tmp("read_knp");
        let write = |name: &str, lines: &[&str]| {
            let p = d.join(name);
            std::fs::write(&p, lines.join("\n")).unwrap();
            p
        };
        let good = "{\"text\":\"신청인\",\"ok\":true,\"truncated\":false,\"heads\":[[\"신청인\"]],\"keys\":[\"a\"]}";
        assert_eq!(
            read_knp(&write("ok.jsonl", &[good])).unwrap().table.len(),
            1
        );
        // heads 가 목록이 아니면 예전에는 빈 목록으로 접었다
        let p = write(
            "heads.jsonl",
            &["{\"text\":\"t\",\"ok\":true,\"truncated\":false,\"heads\":3}"],
        );
        assert!(err_of(read_knp(&p)).contains("heads"));
        let p = write(
            "heads2.jsonl",
            &["{\"text\":\"t\",\"ok\":true,\"truncated\":false,\"heads\":[\"t\"]}"],
        );
        assert!(err_of(read_knp(&p)).contains("heads"));
        // keys 가 목록이 아니면 오류(예전과 같다)
        let p = write(
            "keys.jsonl",
            &["{\"text\":\"t\",\"ok\":true,\"truncated\":false,\"keys\":1}"],
        );
        assert!(err_of(read_knp(&p)).contains("keys"));
        // ok 가 문자열이면 예전에는 참으로 읽었다
        let p = write(
            "okstr.jsonl",
            &["{\"text\":\"t\",\"ok\":\"false\",\"truncated\":false}"],
        );
        assert!(err_of(read_knp(&p)).contains("ok"));
        // ok 가 없어도 오류
        let p = write("oknone.jsonl", &["{\"text\":\"t\",\"truncated\":false}"]);
        assert!(err_of(read_knp(&p)).contains("ok"));
        // truncated 는 형을 보지 않고 그대로 실렸다
        let p = write(
            "trunc.jsonl",
            &["{\"text\":\"t\",\"ok\":true,\"truncated\":\"yes\"}"],
        );
        assert!(err_of(read_knp(&p)).contains("truncated"));
        // 같은 text 가 두 번이면 마지막 줄이 이기던 것
        let p = write("dup.jsonl", &[good, good]);
        assert!(err_of(read_knp(&p)).contains("두 번"));
        // 줄 번호를 알려 준다
        let p = write(
            "line.jsonl",
            &[
                "",
                "{\"text\":\"t\",\"ok\":true,\"truncated\":false,\"keys\":1}",
            ],
        );
        assert!(err_of(read_knp(&p)).contains(":2"));
        let _ = std::fs::remove_dir_all(&d);
    }

    fn recs(qty: Value, def: Value, dl: Value) -> rec::Records {
        rec::Records {
            norms: vec![
                json!({"fam": "f", "subj": "s", "act": "a", "expired": [[1000, 0, 0, [2020, 1, 1], true]]}),
            ],
            qtys: vec![qty],
            defs: vec![def],
            typing: vec![],
            dls: vec![dl],
            qty_dropped: 0,
            local_reserve: indexmap::IndexMap::new(),
        }
    }

    #[test]
    fn shard_lines_drop_only_truthy_expired() {
        // 만료가 아닌 값(false·null·0)이 실린 레코드는 샤드에서 사라지면 안 된다
        let r = recs(
            json!({"fam": "f", "subj": "s", "act": "a", "kind": "day", "expired": false}),
            json!({"fam": "f", "term": "t", "expired": Value::Null}),
            json!({"fam": "f", "expired": 0}),
        );
        assert_eq!(
            shard_lines(&r).unwrap().len(),
            4,
            "규범 1 + 수치·정의·기한 3"
        );
        // 문자열 `"false"` 는 klaw-sem `flag_on` 처럼 만료가 아니다(단독 경로 `truthy` 는 참으로 읽어 샤드에서 뺐다)
        let r = recs(
            json!({"fam": "f", "subj": "s", "act": "a", "kind": "day", "expired": "false"}),
            json!({"fam": "f", "term": "t", "expired": "false"}),
            json!({"fam": "f", "expired": "false"}),
        );
        assert_eq!(
            shard_lines(&r).unwrap().len(),
            4,
            "문자열 false 는 만료가 아니다"
        );
        let r = recs(
            json!({"fam": "f", "subj": "s", "act": "a", "kind": "day", "expired": [[1000, 0, 0, [2020, 1, 1], true]]}),
            json!({"fam": "f", "term": "t", "expired": [[1000, 0, 0, [2020, 1, 1], true]]}),
            json!({"fam": "f", "expired": [[1000, 0, 0, [2020, 1, 1], true]]}),
        );
        // 규범은 만료 표지를 단 채 남고, 수치·정의·기한은 빠진다
        let out = shard_lines(&r).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, "norm");
    }

    #[test]
    fn shard_of_matches_python() {
        assert_eq!(shard_of("a|b|c"), 62);
        assert_eq!(shard_of("민법|채권자|이행|청구"), 56);
        assert_eq!(shard_of(""), 25);
    }

    #[test]
    fn shard_lines_group_national_and_ordinance_by_base_fam_m1() {
        let rec = |fam: &str, ordinance: bool| {
            // def·dl 은 자치법규 표지(`ordinance: true`)가 있는 레코드만 base fam 으로 접힌다 (verify#3 M1, blk-1).
            let def = if ordinance {
                json!({"fam": fam, "term": "공직자", "ordinance": true})
            } else {
                json!({"fam": fam, "term": "공직자"})
            };
            let dl = if ordinance {
                json!({"fam": fam, "ordinance": true})
            } else {
                json!({"fam": fam})
            };
            rec::Records {
                norms: vec![json!({"fam": fam, "subj": "장관", "act": "허가"})],
                qtys: vec![
                    json!({"fam": fam, "subj": "심의위원회 위원", "act": "임기", "kind": "년"}),
                ],
                defs: vec![def],
                typing: vec![],
                dls: vec![dl],
                qty_dropped: 0,
                local_reserve: Default::default(),
            }
        };
        let national = shard_lines(&rec("임기시험법", false)).unwrap();
        let seoul = shard_lines(&rec("임기시험법@서울특별시", true)).unwrap();
        // 국가법령과 조례가 4종 샤드 모두 같은 fam base 로 같은 샤드 번호에 모인다.
        assert_eq!(national.len(), 4);
        assert_eq!(national[0].1, seoul[0].1, "norm 샤드 번호");
        assert_eq!(national[1].1, seoul[1].1, "qty 샤드 번호");
        assert_eq!(national[2].1, seoul[2].1, "def 샤드 번호");
        assert_eq!(national[3].1, seoul[3].1, "dl 샤드 번호");
        assert_ne!(shard_of("임기시험법@서울특별시|장관|허가"), national[0].1);
        assert_ne!(shard_of("임기시험법@서울특별시|공직자"), national[2].1);
        assert_ne!(shard_of("임기시험법@서울특별시"), national[3].1);

        // 자치법규가 아닌 `fam@부처`(행정규칙) def·dl 은 표지가 없어 원본 fam 샤드로 격리를 지킨다.
        let admin = shard_lines(&rec("임기시험법@재외동포청", false)).unwrap();
        assert_eq!(admin[0].1, national[0].1, "norm 은 기존대로 base fam 샤드");
        assert_eq!(admin[1].1, national[1].1, "qty 도 기존대로 base fam 샤드");
        assert_eq!(
            admin[2].1,
            shard_of("임기시험법@재외동포청|공직자"),
            "행정규칙 def 는 원본 fam 샤드"
        );
        assert_eq!(
            admin[3].1,
            shard_of("임기시험법@재외동포청"),
            "행정규칙 dl 은 원본 fam 샤드"
        );
        assert_ne!(admin[2].1, national[2].1);
        assert_ne!(admin[3].1, national[3].1);
    }

    #[test]
    fn fam_shard_base_ordinance_folds_only_autonomous_records() {
        assert_eq!(
            fam_shard_base_ordinance("고성군건축조례@경상남도 고성군", true),
            "고성군건축조례"
        );
        assert_eq!(
            fam_shard_base_ordinance(
                "부패방지및국민권익위원회의설치와운영에관한법률@재외동포청",
                false
            ),
            "부패방지및국민권익위원회의설치와운영에관한법률@재외동포청"
        );
        assert_eq!(fam_shard_base_ordinance("임기시험법", false), "임기시험법");
    }

    #[test]
    fn record_ordinance_reads_missing_as_false_and_true_flag_as_true() {
        assert!(!record_ordinance(&json!({"fam": "a"})));
        assert!(record_ordinance(&json!({"fam": "a", "ordinance": true})));
        assert!(!record_ordinance(&json!({"fam": "a", "ordinance": false})));
    }

    #[test]
    #[should_panic(expected = "키 \"ordinance\" 가 불리언이 아니다")]
    fn record_ordinance_rejects_non_bool() {
        let _ = record_ordinance(&json!({"fam": "a", "ordinance": "true"}));
    }

    #[test]
    fn fam_shard_base_folds_org_suffix_matching_consumer_contract() {
        assert_eq!(fam_shard_base("임기시험법@서울특별시"), "임기시험법");
        assert_eq!(fam_shard_base("임기시험법"), "임기시험법");
    }

    #[test]
    fn fam_shard_base_trims_org_whitespace_matching_consumer_contract() {
        // verify#104 2차 validNB-2: 소비자 fam_group_key 는 org 앞뒤 공백을 벗긴 뒤 빈 접미를 거부한다.
        // 생산자도 같은 기준을 써서 공백 변형 기관명이 같은 base 를 내고 공백뿐 접미는 거부된다.
        assert_eq!(fam_shard_base("임기시험법@ 서울특별시 "), "임기시험법");
        assert_eq!(fam_shard_base("임기시험법@서울특별시\t"), "임기시험법");
    }

    #[test]
    fn fam_shard_base_ordinance_normalizes_non_autonomous_org_whitespace_104() {
        // verify#104 2차 validNB-2: 비자치 def·dl 은 소비자 fam_group_key_ordinance 와 같은
        // `base@trim(org)` 열쇠로 샤딩해 공백 변형 레코드가 같은 샤드에서 비교된다.
        assert_eq!(
            fam_shard_base_ordinance("근로자참여법@ 국립과천과학관 ", false),
            "근로자참여법@국립과천과학관"
        );
        assert_eq!(
            fam_shard_base_ordinance("근로자참여법@국립과천과학관", false),
            "근로자참여법@국립과천과학관"
        );
        assert_eq!(
            fam_shard_base_ordinance("임기시험법@ 서울특별시 ", true),
            "임기시험법"
        );
        // 안쪽 공백은 소비자처럼 그대로 둔다(과잉 병합 방지).
        assert_eq!(
            fam_shard_base_ordinance("건축법@경상남도  고성군", false),
            "건축법@경상남도  고성군"
        );
    }

    #[test]
    #[should_panic(expected = "fam 지자체 접미가 비어 있다")]
    fn fam_shard_base_rejects_empty_org_suffix() {
        let _ = fam_shard_base("임기시험법@");
    }

    #[test]
    #[should_panic(expected = "fam 지자체 접미가 비어 있다")]
    fn fam_shard_base_rejects_whitespace_only_org_suffix() {
        let _ = fam_shard_base("임기시험법@  ");
    }

    #[test]
    #[should_panic(expected = "fam 이 비어 있다")]
    fn fam_shard_base_rejects_empty_base_with_org() {
        let _ = fam_shard_base("@서울특별시");
    }

    #[test]
    #[should_panic(expected = "fam 이 비어 있다")]
    fn fam_shard_base_rejects_empty_fam() {
        let _ = fam_shard_base("");
    }

    #[test]
    fn quantities_like_python() {
        let (q, d) =
            qty::quantities_ex("위원의 임기는 1년 6개월 이내로 하며 3분의 2 이상, 5명 미만")
                .unwrap();
        let got: Vec<String> = q
            .iter()
            .map(|(k, v)| {
                format!(
                    "{k} {} {:?} {} {}",
                    v.lo,
                    v.hi.as_ref().map(|h| h.to_string()),
                    v.lo_o,
                    v.hi_o
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                "month 0 Some(\"18\") false false",
                "person 0 Some(\"4\") false false",
                "ratio 2/3 None false false"
            ]
        );
        assert_eq!(d, 0);
        let (q, d) = qty::quantities_ex("홍보 3명, 통계 1명").unwrap();
        assert!(q.is_empty());
        assert_eq!(d, 1);
    }

    #[test]
    fn conds_like_python() {
        let l =
            text::cond_lits("채무가 당사자쌍방의 책임없는 사유로 이행할 수 없게 된 경우").unwrap();
        assert_eq!(
            l,
            vec![
                ("책임:채권자".to_string(), true),
                ("책임:채무자".to_string(), true),
                ("채무가이행할수없게".to_string(), false)
            ]
        );
        assert_eq!(text::canon("공개하지"), "공개");
        assert_eq!(
            text::cond_atom("신고하지 아니한 경우"),
            ("신고".to_string(), true)
        );
        // U+001C 는 파이썬에서 공백이다
        assert_eq!(text::canon("공개\u{1c}하지"), "공개");
    }

    #[test]
    fn case_records_isolate_fams_and_skip_qtys() {
        let law = json!({
            "id": "PREC99",
            "name": "판례 2025다1",
            "kind": "판례",
            "org": "",
            "doc": "prec",
            "level": 9,
            "case_atom": "사안: 판례 2025다1 (99)",
            "fams": ["갑법", "을법"],
            "articles": [{"code": 100_000_000, "title": "", "text": "", "deleted": false, "paras": [{"no": 1, "text": "피고는 30일 이내에 1억원을 지급하여야 한다.", "items": [], "deleted": false}]}]
        });
        let ctx = rec::law_ctx(&law, None, None).unwrap();
        assert!(
            ctx.fams.is_none(),
            "Case documents must not fan out into cited law fams"
        );

        let rows = vec![json!({
            "law": "PREC99",
            "art": 200_000_000,
            "para": 1,
            "item": 0,
            "mok": 0,
            "sent": 1,
            "unit": "para",
            "role": "main",
            "ok": true,
            "text": "피고는 30일 이내에 1억원을 지급하여야 한다.",
            "refs": [],
            "readings": 1,
            "ir": [{
                "mod": "OBL",
                "subj": "피고",
                "act": "지급",
                "obj": "1억원",
                "args": ["30일 이내에"],
                "conds": [],
                "excs": []
            }]
        })];
        let (_st, recs) = process_rows(&law, &rows, None, None, None).unwrap();
        assert_eq!(recs.norms.len(), 1);
        assert_eq!(
            recs.norms[0].get("fam").and_then(|v| v.as_str()),
            Some("PREC99")
        );
        assert!(
            recs.qtys.is_empty(),
            "Case documents must not emit quantity conflict records"
        );
        assert!(recs.defs.is_empty());
        assert!(recs.dls.is_empty());
    }

    #[test]
    fn quantities_compound_time_person_ranges_and_krw_work() {
        // #585: 시간+분 복합 단위, '인' 단위, 양끝 '부터~까지', '을 초과'
        let (q_hm, _) = qty::quantities_ex("회의는 1시간 30분 이내로 한다").unwrap();
        assert_eq!(q_hm.len(), 1);
        assert_eq!(q_hm[0].0, "minute");
        assert_eq!(q_hm[0].1.lo, num_bigint::BigInt::from(0).into());
        assert_eq!(q_hm[0].1.hi, Some(num_bigint::BigInt::from(90).into()));

        let (q_in, _) = qty::quantities_ex("위원은 15인 이내로 한다").unwrap();
        assert_eq!(q_in.len(), 1);
        assert_eq!(q_in[0].0, "person");
        assert_eq!(q_in[0].1.lo, num_bigint::BigInt::from(0).into());
        assert_eq!(q_in[0].1.hi, Some(num_bigint::BigInt::from(15).into()));

        let (q_rng, _) = qty::quantities_ex("15일부터 25일까지 제출한다").unwrap();
        assert_eq!(q_rng.len(), 1);
        assert_eq!(q_rng[0].0, "day");
        assert_eq!(q_rng[0].1.lo, num_bigint::BigInt::from(15).into());
        assert_eq!(q_rng[0].1.hi, Some(num_bigint::BigInt::from(25).into()));
        assert!(!q_rng[0].1.lo_o && !q_rng[0].1.hi_o);

        let (q_exc, _) = qty::quantities_ex("30일을 초과하여 보유할 수 없다").unwrap();
        assert_eq!(q_exc.len(), 1);
        assert_eq!(q_exc[0].0, "day");
        assert_eq!(q_exc[0].1.lo, num_bigint::BigInt::from(30).into());
        assert_eq!(q_exc[0].1.hi, None);
        assert!(q_exc[0].1.lo_o);

        // #603: 상위 단위 무원 복합 금액 ('1억 5,000만원', '1억 2천5백만원', '1만 500원') 및 제N조 보존
        for (txt, expected) in [
            ("사업자는 1억 5,000만원으로 납부한다.", 150_000_000i64),
            ("사업자는 2억 5,000만원으로 납부한다.", 250_000_000),
            ("사업자는 1억 500만원으로 납부한다.", 105_000_000),
            ("사업자는 1억 2천5백만원으로 납부한다.", 125_000_000),
            ("수수료는 1만 5,000원으로 한다.", 15_000),
            ("수수료는 1만 500원으로 한다.", 10_500),
            ("제1조 1억 5,000만원으로 한다.", 150_000_000),
        ] {
            let (qs, _) = qty::quantities_ex(txt).unwrap();
            assert_eq!(qs.len(), 1, "{txt}");
            assert_eq!(qs[0].0, "won", "{txt}");
            assert_eq!(
                qs[0].1.lo,
                num_bigint::BigInt::from(expected).into(),
                "{txt}"
            );
            assert_eq!(
                qs[0].1.hi,
                Some(num_bigint::BigInt::from(expected).into()),
                "{txt}"
            );
        }
    }

    #[test]
    fn deadlines_extract_haeya_and_item_units_with_ext_flag() {
        // #618: '~해야 한다' 종결형, 호('item') 단위, ext 표지 기록 및 folded 중복 배제
        let law = json!({
            "id": "L001",
            "name": "기한시험법",
            "kind": "법률",
            "org": "",
            "context": true,
            "articles": [{"code": 1000, "title": "", "text": "", "deleted": false, "paras": []}]
        });
        let rows = vec![
            json!({
                "law": "L001", "art": 1000, "para": 1, "item": 1000, "mok": 0, "sent": 0,
                "unit": "item", "role": "main", "ok": true,
                "text": "신청인은 신청일 10일 전까지 통보해야 한다.",
                "refs": [], "readings": 1, "ir": []
            }),
            json!({
                "law": "L001", "art": 1000, "para": 1, "item": 2000, "mok": 0, "sent": 0,
                "unit": "item", "role": "main", "ok": true,
                "text": "신청인은 통보한 날부터 5일 이내에 신청해야 한다.",
                "refs": [], "readings": 1, "ir": []
            }),
            json!({
                "law": "L001", "art": 1000, "para": 1, "item": 1000, "mok": 0, "sent": 0,
                "unit": "para", "role": "main", "ok": true, "folded": true,
                "text": "다음 각 호를 따른다. ⟨신청인은 신청일 10일 전까지 통보해야 한다.⟩",
                "refs": [], "readings": 1, "ir": []
            }),
        ];
        let (_st, recs) = process_rows(&law, &rows, None, None, None).unwrap();
        assert_eq!(recs.dls.len(), 2);
        assert_eq!(recs.dls[0]["item"], 1000);
        assert_eq!(recs.dls[0]["w"], -10);
        assert_eq!(recs.dls[0]["ext"], true);
        assert_eq!(recs.dls[1]["item"], 2000);
        assert_eq!(recs.dls[1]["w"], 5);
        assert_eq!(recs.dls[1]["ext"], true);
    }
}
