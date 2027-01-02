//! `#388` Part 3 완료 게이트 **G1**: 8종 비국소·구조 변이 시나리오 바이트 0-Diff 통합 검증기.
//!
//! 검증 시나리오 (영속 증분 캐시 실행 vs 클린 비캐시 실행 전 산출물 바이트 비교):
//! 1. `S1_article_edit`: 단일 조문 본문 수정 (`sem` 조문 슬라이스 `art_sig` 부분 재사용 + 타 법령 `_rec` 재사용)
//! 2. `S2_article_add_delete`: 중간 조문 추가·말미 조문 삭제 + 범위 인용(`제1조부터 제4조까지`) `live_labels` 무효화
//! 3. `S3_rename_org_dot_fold`: 개명, 지자체 `org`(`byname_orgs` ↔ 빈-`org` 덮어쓰기), 가운뎃점(`·`/`ㆍ`/`・`) `fold_id` 충돌
//! 4. `S4_junyong_target_edit`: 피준용 대상 조문 수정 → 호출 지점 준용 간선 재전파 및 전역 `serial` 재부여
//! 5. `S5_junyong_dst_expiry_meta`: 피준용 조항 만료 기한(`expired`) 및 호출 법령 위임 사슬(`chains`) 메타 수정
//! 6. `S6_date_advance_future_flip`: 기준일(`--date`) 변경으로 `future` 해제 및 구조 결함 등급(`date_adjust` `M`→`A`) 전환
//! 7. `S7_external_to_ok`: 코퍼스 밖 미해석 인용(`external` → `ok`) 신규 편입 및 시행령 `delegationUnreceived` 해소
//! 8. `S8_ordin_multishard_merge`: 자치법규 다중 샤드(`p00`·`p01`) 교차 문맥 인용 및 요약·커버리지 비율 병합

use indexmap::IndexMap;
use klaw_check::py::{dumps as check_dumps, Code};
use klaw_check::{compact_law, CachedLaw, Checker, Law as CheckLaw, LawIn, Node};
use klaw_resolve::{
    annex_one, load_resolve_cache_entry, resolve_cache_entry_path, resolve_cache_version_dir,
    resolve_one, resolve_one_tracked, write_annex, write_deleg, write_ref,
    write_resolve_cache_atomic, CachedResolveLaw, Ctx as ResolveCtx, Law as ResolveLaw, LawHead,
};
use klaw_sem::chains::{delegation_chains, LawBrief};
use klaw_sem::junyong::{self, JunyongEnv};
use klaw_sem::pyjson::{self, Style};
use klaw_sem::sem::{self, Env as SemEnv, RecOut};
use klaw_sem::total::{coverage, Total};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageCacheCounters {
    pub resolve_hits: usize,
    pub check_compact_hits: usize,
    pub sem_law_hits: usize,
    pub junyong_edge_hits: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScenarioVerdict {
    pub id: String,
    pub description: String,
    pub files_compared: usize,
    pub zero_diff: bool,
    pub first_mismatch: Option<String>,
    pub cache_hits: StageCacheCounters,
    /// 캐시 예열 뒤 변이 스냅샷의 증분 실행 시간(마이크로초). 예열 시간은 포함하지 않는다.
    /// 계측 필드가 없던 옛 리포트 JSON도 읽을 수 있게 기본값 0으로 둔다.
    #[serde(default)]
    pub incremental_elapsed_us: u64,
    /// 같은 변이 스냅샷의 캐시 없는 클린 실행 시간(마이크로초).
    #[serde(default)]
    pub clean_elapsed_us: u64,
    /// 증분 배수 × 1000 (`clean / incremental`, 1000 = 1.000배).
    /// 합성 소형 코퍼스의 측정값이라 실코퍼스 게이트 기준(1법령 수정 10배 등)의
    /// 통과 판정으로 쓰지 않는다. 판정은 실코퍼스 측정으로만 한다.
    #[serde(default)]
    pub speedup_milli: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct G1SuiteReport {
    pub total_scenarios: usize,
    pub passed_scenarios: usize,
    pub all_zero_diff: bool,
    pub scenarios: Vec<ScenarioVerdict>,
    /// 전 시나리오 증분 실행 시간 합(마이크로초). 옛 리포트 JSON 호환을 위해 기본값 0.
    #[serde(default)]
    pub total_incremental_elapsed_us: u64,
    /// 전 시나리오 클린 실행 시간 합(마이크로초).
    #[serde(default)]
    pub total_clean_elapsed_us: u64,
    /// 전체 증분 배수 × 1000. 시나리오별 배수의 평균이 아니라 시간 합끼리의 비율이다.
    #[serde(default)]
    pub overall_speedup_milli: u64,
}

/// 증분 배수 × 1000. 증분 시간이 0이면 나눌 수 없어 0으로 둔다(측정 경로는 최소 1µs로 고정).
/// `u128` 중간 계산으로 `clean * 1000`이 `u64`를 넘겨도 먼저 잘리지 않게 하고,
/// 최종 결과만 `u64::MAX`로 포화시킨다.
pub fn speedup_milli(clean_elapsed_us: u64, incremental_elapsed_us: u64) -> u64 {
    if incremental_elapsed_us == 0 {
        return 0;
    }
    let milli = (clean_elapsed_us as u128 * 1000) / incremental_elapsed_us as u128;
    milli.min(u64::MAX as u128) as u64
}

/// 준용 줄 집합을 refs 안 **위치(줄 번호)가 아니라 내용**으로 맞춘다 (#2).
///
/// 준용 목록은 refs 의 부분집합(같은 dict)이라, 줄 번호 색인으로 가리키면 refs
/// 차례가 바뀌는 순간 다른 인용을 준용으로 오인한다. 내용 집합으로 맞추면 차례와
/// 무관하고(INV-06), refs 에 없는 준용 줄은 침묵 통과하지 않고 오류로 낸다
/// (INV-03). 같은 내용의 refs 줄이 여럿이면 호출 쪽이 첫 등장만 준용으로 표시해
/// 기존 첫 위치 의미론을 그대로 지킨다.
fn junyong_line_set<'a>(
    jun_lines: &[&'a str],
    ref_lines: &[&'a str],
) -> Result<HashSet<&'a str>, String> {
    let refs: HashSet<&str> = ref_lines.iter().copied().collect();
    let mut out: HashSet<&str> = HashSet::with_capacity(jun_lines.len());
    for ln in jun_lines {
        if !refs.contains(ln) {
            return Err(format!("junyong line missing from refs: {ln}"));
        }
        out.insert(ln);
    }
    Ok(out)
}

/// refs 줄마다 준용 표시 여부. 같은 내용의 refs 줄이 여럿이면 첫 등장만 준용이다
/// (기존 첫 위치 의미론, #107 validNB). 중복 줄의 검사 출력은 동일해서 파이프라인
/// 산출물만으로는 이 의미론을 가를 수 없으므로, 표시 계산을 순수 함수로 떼어
/// 대조 테스트로 직접 고정한다(INV-10).
fn junyong_flags(jun_set: &HashSet<&str>, ref_lines: &[&str]) -> Vec<bool> {
    let mut seen: HashSet<&str> = HashSet::new();
    ref_lines
        .iter()
        .map(|ln| jun_set.contains(ln) && seen.insert(ln))
        .collect()
}

fn sha256_hex(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
        h.update([0xff]);
    }
    let d = h.finalize();
    let mut out = String::with_capacity(64);
    for b in d {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn apply_date_marks(mut laws: Vec<Value>, date: &str) -> Result<Vec<Value>, String> {
    let d_digits: String = date.chars().filter(|c| c.is_ascii_digit()).collect();
    if d_digits.len() != 8 {
        return Err(format!("invalid 8-digit basis date: {date}"));
    }
    let basis = (
        d_digits[0..4].parse::<i64>().unwrap_or(0),
        d_digits[4..6].parse::<i64>().unwrap_or(0),
        d_digits[6..8].parse::<i64>().unwrap_or(0),
    );
    for law in &mut laws {
        if let Some(arts) = law.get_mut("articles").and_then(|v| v.as_array_mut()) {
            for art in arts {
                let eff: String = art
                    .get("effective")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .chars()
                    .filter(|c| c.is_ascii_digit())
                    .collect();
                if eff.len() == 8 && eff > d_digits {
                    if let Some(ao) = art.as_object_mut() {
                        ao.insert("future".into(), Value::Bool(true));
                    }
                }
            }
        }
        let mut exp_rows = Vec::new();
        let mut any_passed = false;
        if let Some(targets) = law
            .get("expiry")
            .and_then(|x| x.get("targets"))
            .and_then(|x| x.as_array())
        {
            for t in targets {
                let Some(ea) = t.get("expires").and_then(|x| x.as_array()) else {
                    continue;
                };
                if ea.len() != 3 {
                    continue;
                }
                let (Some(ey), Some(em), Some(ed)) =
                    (ea[0].as_i64(), ea[1].as_i64(), ea[2].as_i64())
                else {
                    continue;
                };
                let passed = (ey, em, ed) < basis;
                if passed {
                    any_passed = true;
                }
                exp_rows.push(json!([
                    t.get("art").cloned().unwrap_or(json!(0)),
                    t.get("para").cloned().unwrap_or(json!(0)),
                    t.get("item").cloned().unwrap_or(json!(0)),
                    [ey, em, ed],
                    passed
                ]));
            }
        }
        if any_passed {
            if let Some(lo) = law.as_object_mut() {
                lo.insert("expired".into(), Value::Array(exp_rows));
            }
        }
    }
    Ok(laws)
}

fn check_obj_line(o: &Map<String, Value>) -> String {
    let mut s = String::new();
    check_dumps(&mut s, &Value::Object(o.clone()));
    s.push('\n');
    s
}

/// 단일 스냅샷에 대해 `parse/date → resolve → check → chains → sem → junyong` 전 단계를 실행하고
/// 결정적 산출물 바이트 맵과 단계별 캐시 적중 수를 반환한다.
pub fn run_pipeline_snapshot(
    raw_laws: &[Value],
    date: &str,
    out_dir: &Path,
    cache_dir: Option<&Path>,
) -> Result<(BTreeMap<String, Vec<u8>>, StageCacheCounters), String> {
    run_pipeline_snapshot_opts(raw_laws, date, out_dir, cache_dir, true)
}

fn run_pipeline_snapshot_opts(
    raw_laws: &[Value],
    date: &str,
    out_dir: &Path,
    cache_dir: Option<&Path>,
    check_witness: bool,
) -> Result<(BTreeMap<String, Vec<u8>>, StageCacheCounters), String> {
    fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let mut counters = StageCacheCounters::default();
    let laws = apply_date_marks(raw_laws.to_vec(), date)?;

    // 1. Resolve (ResolveWitness 비국소 증인 캐시 연동)
    let mut rctx = ResolveCtx::default();
    let mut serialized_laws = Vec::with_capacity(laws.len());
    for l in &laws {
        let line = serde_json::to_string(l).map_err(|e| e.to_string())?;
        let head: LawHead = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        rctx.add(&head);
        serialized_laws.push((
            line,
            l.get("context").and_then(|v| v.as_bool()).unwrap_or(false),
        ));
    }
    rctx.finish();

    // klaw-build 는 `<cache_dir>/resolve` 를 `--cache-dir` 로 넘기고 klaw-resolve 가 그 아래
    // `resolve_v_<hash>` 를 만든다. 게이트도 같은 디렉터리를 보도록 `resolve` 단계를 거친다.
    let res_cache_dir = cache_dir.map(|c| c.join("resolve").join(resolve_cache_version_dir()));
    if let Some(d) = &res_cache_dir {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }

    let (mut refs_buf, mut deleg_buf, mut jun_buf, mut annex_buf) =
        (String::new(), String::new(), String::new(), String::new());

    for (line, is_ctx) in &serialized_laws {
        if *is_ctx {
            continue;
        }
        if let Some(rcd) = &res_cache_dir {
            // G1 게이트는 항상 annex_one 결과를 함께 기록하므로 annex=true 키와
            // `laws/env1/<xx>/<ckey>.pack` 봉투 경로를 공유한다 (`#66` PR-1b).
            let cp = resolve_cache_entry_path(rcd, false, true, line);
            if let Some(ent) = load_resolve_cache_entry(&cp) {
                if !check_witness || ent.is_valid_in(&rctx) {
                    counters.resolve_hits += 1;
                    refs_buf.push_str(&ent.r);
                    deleg_buf.push_str(&ent.d);
                    jun_buf.push_str(&ent.j);
                    annex_buf.push_str(&ent.a);
                    continue;
                }
            }
            let rlaw: ResolveLaw = serde_json::from_str(line).map_err(|e| e.to_string())?;
            let (o, wit) = resolve_one_tracked(&rlaw, &rctx);
            let (mut r, mut d, mut j, mut a) =
                (String::new(), String::new(), String::new(), String::new());
            for x in &o.refs {
                write_ref(&mut r, &rlaw.id, &rlaw.name, x);
            }
            for x in &o.deleg {
                write_deleg(&mut d, &rlaw.id, &rlaw.name, x);
            }
            for &x in &o.junyong {
                write_ref(&mut j, &rlaw.id, &rlaw.name, &o.refs[x]);
            }
            let annexes = annex_one(&rlaw)?;
            for x in &annexes {
                write_annex(&mut a, &rlaw.id, &rlaw.name, x);
            }
            let cited_targets_head_hash = wit.cited_targets_head_hash(&rctx);
            let ent = CachedResolveLaw {
                witness: wit,
                cited_targets_head_hash,
                r: r.clone(),
                d: d.clone(),
                j: j.clone(),
                a: a.clone(),
                counts: [o.refs.len(), o.deleg.len(), o.junyong.len(), annexes.len()],
            };
            write_resolve_cache_atomic(&cp, &ent)?;
            refs_buf.push_str(&r);
            deleg_buf.push_str(&d);
            jun_buf.push_str(&j);
            annex_buf.push_str(&a);
        } else {
            let rlaw: ResolveLaw = serde_json::from_str(line).map_err(|e| e.to_string())?;
            let o = resolve_one(&rlaw, &rctx);
            for x in &o.refs {
                write_ref(&mut refs_buf, &rlaw.id, &rlaw.name, x);
            }
            for x in &o.deleg {
                write_deleg(&mut deleg_buf, &rlaw.id, &rlaw.name, x);
            }
            for &x in &o.junyong {
                write_ref(&mut jun_buf, &rlaw.id, &rlaw.name, &o.refs[x]);
            }
            for x in &annex_one(&rlaw)? {
                write_annex(&mut annex_buf, &rlaw.id, &rlaw.name, x);
            }
        }
    }

    let jlines: Vec<&str> = jun_buf.lines().filter(|l| !l.trim().is_empty()).collect();
    let ref_lines: Vec<&str> = refs_buf.lines().filter(|l| !l.trim().is_empty()).collect();
    // #2: 준용은 refs 줄 번호가 아니라 내용으로 맞춘다.
    let jun_set = junyong_line_set(&jlines, &ref_lines)?;
    let jun_flags = junyong_flags(&jun_set, &ref_lines);

    // 2. Check (CachedLaw 골격 캐시 + 11개 결함 섹션 순서 + 시행령 역 1-hop deleg_fault)
    let chk_cache_dir = cache_dir.map(|c| c.join("check"));
    if let Some(d) = &chk_cache_dir {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let clean_date: String = date.chars().filter(|c| c.is_ascii_digit()).collect();
    let mut check_laws: Vec<CheckLaw> = Vec::with_capacity(laws.len());
    for (line, _) in &serialized_laws {
        if let Some(ccd) = &chk_cache_dir {
            let key = sha256_hex(&[b"chk.v1", clean_date.as_bytes(), line.as_bytes()]);
            let cp = ccd.join(format!("{key}.json"));
            if let Ok(cb) = fs::read(&cp) {
                if let Ok(cached) = serde_json::from_slice::<CachedLaw>(&cb) {
                    counters.check_compact_hits += 1;
                    check_laws.push(CheckLaw::from_cached(cached));
                    continue;
                }
            }
            let lin: LawIn = serde_json::from_str(line).map_err(|e| e.to_string())?;
            let built = compact_law(lin, &clean_date, false)?;
            let eb = serde_json::to_vec(&built.to_cached())
                .map_err(|e| format!("check cache encode: {e}"))?;
            fs::write(&cp, eb).map_err(|e| format!("check cache write: {e}"))?;
            check_laws.push(built);
        } else {
            let lin: LawIn = serde_json::from_str(line).map_err(|e| e.to_string())?;
            check_laws.push(compact_law(lin, &clean_date, false)?);
        }
    }

    let ck = Checker::new(check_laws, clean_date);
    let mut faults_buf = String::new();
    for ln in annex_buf.lines().filter(|l| !l.trim().is_empty()) {
        let obj: Map<String, Value> = serde_json::from_str(ln).map_err(|e| e.to_string())?;
        if let Some(f) = ck.annex_fault(&obj)? {
            faults_buf.push_str(&check_obj_line(&f));
        }
    }
    for f in ck.duplicate_faults()? {
        faults_buf.push_str(&check_obj_line(&f));
    }
    for l in &ck.laws {
        for f in &l.signals {
            faults_buf.push_str(&check_obj_line(f));
        }
    }
    for l in &ck.laws {
        for f in &l.periods {
            faults_buf.push_str(&check_obj_line(f));
        }
    }
    for l in &ck.laws {
        for f in &l.expiries {
            faults_buf.push_str(&check_obj_line(f));
        }
    }

    let mut jun_by_line: HashMap<&str, (Node, Node)> = HashMap::new();
    let mut checked_by_line: HashMap<&str, String> = HashMap::new();
    let mut received: HashSet<(String, String, Code)> = HashSet::new();
    let mut refs_checked_lines: Vec<String> = Vec::with_capacity(ref_lines.len());

    for (&ln, &is_jun) in ref_lines.iter().zip(&jun_flags) {
        let mut r_obj: Map<String, Value> = serde_json::from_str(ln).map_err(|e| e.to_string())?;
        let out = ck.check_ref(&mut r_obj, is_jun)?;
        let checked_ln = check_obj_line(&r_obj);
        if let Some(f) = out.fault {
            faults_buf.push_str(&check_obj_line(&f));
        }
        if let Some(recv) = out.recv {
            received.insert(recv);
        }
        if let Some(jn) = out.jun {
            jun_by_line.insert(ln, jn);
        }
        if is_jun {
            checked_by_line.insert(ln, checked_ln.clone());
        }
        refs_checked_lines.push(checked_ln);
    }

    for ln in deleg_buf.lines().filter(|l| !l.trim().is_empty()) {
        let d_obj: Map<String, Value> = serde_json::from_str(ln).map_err(|e| e.to_string())?;
        if let Some(f) = ck.deleg_fault(&d_obj, |s, d, art| {
            received.contains(&(s.to_string(), d.to_string(), art.clone()))
        })? {
            faults_buf.push_str(&check_obj_line(&f));
        }
    }
    for f in ck.addendum_faults() {
        faults_buf.push_str(&check_obj_line(&f));
    }
    let mut j_edges = Vec::with_capacity(jlines.len());
    for ln in &jlines {
        if let Some(e) = jun_by_line.get(ln) {
            j_edges.push(e.clone());
        }
    }
    for f in ck.junyong_faults(&j_edges) {
        faults_buf.push_str(&check_obj_line(&f));
    }
    let refs_checked_buf: String = refs_checked_lines.concat();

    // 3. Chains + Sem (조문 단위 art_sig + _rec 피클 캐시) + Junyong (간선 캐시 + serial 재부여)
    let briefs: Vec<LawBrief> = laws
        .iter()
        .map(|l| {
            LawBrief::from_value(
                l,
                l.get("context").and_then(|v| v.as_bool()).unwrap_or(false),
            )
        })
        .collect();

    let ref_pairs: Vec<(Option<String>, Option<String>)> = refs_checked_lines
        .iter()
        .filter_map(|ln| {
            let v: Value = serde_json::from_str(ln).ok()?;
            let s = v.get("src").and_then(|x| x.as_str()).map(String::from);
            let d = v.get("dst").and_then(|x| x.as_str()).map(String::from);
            Some((s, d))
        })
        .collect();
    let chains = delegation_chains(&briefs, ref_pairs);
    let chains_bytes = pyjson::std_string(&Value::Object(chains.clone())).into_bytes();

    // 영속 캐시 모드에서는 sem 디렉터리를 cache_dir 아래에 두고 out_dir/sem 으로 동기화해 $out 삭제 재실행도 검증한다.
    let sem_work_root = match cache_dir {
        Some(cd) => cd.join("sem_persist"),
        None => out_dir.to_path_buf(),
    };
    let sem_dir = sem_work_root.join("sem");
    let rec_dir = sem_dir.join("_rec");
    let rec_idx_path = sem_dir.join("_rec_index.pkl");
    let shards_dir = sem_work_root.join("shards");
    fs::create_dir_all(&sem_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&shards_dir).map_err(|e| e.to_string())?;
    for ent in fs::read_dir(&shards_dir)
        .map_err(|e| e.to_string())?
        .flatten()
    {
        if ent.path().extension().and_then(|s| s.to_str()) == Some("jsonl") {
            let _ = fs::remove_file(ent.path());
        }
    }
    let _ = fs::remove_file(sem_work_root.join("junyong_audit.jsonl"));

    let sem_ver = "g1-sem-v3";
    let rec_ver = klaw_rec::recpkl::ver_of(r#"["g1-sem-v3","g1-rec-v1",false]"#)?;
    let mut rec_todo: HashSet<String> = HashSet::new();
    let mut rec_meta = HashMap::new();
    let mut rec_drop = Vec::new();
    let mut rec_index = if cache_dir.is_some() {
        fs::create_dir_all(&rec_dir).map_err(|e| e.to_string())?;
        // 손상 색인을 빈 색인으로 침묵 처리하지 않는다: klaw-rec·klaw-sem 과 같이 경고한다 (#22 리뷰).
        let idx = match klaw_rec::recpkl::Index::try_load(&rec_idx_path, &rec_ver) {
            Ok(i) => i,
            Err(e) => {
                eprintln!("klaw-g1-gate: rec index 경고: {e} — 손상된 색인을 빈 색인으로 보고 다시 분석합니다");
                klaw_rec::recpkl::Index {
                    ver: rec_ver.clone(),
                    map: Default::default(),
                }
            }
        };
        for l in &laws {
            if l.get("context").and_then(|v| v.as_bool()).unwrap_or(false) {
                continue;
            }
            let lid = klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null));
            let vol = sem::volatile(l);
            let sha = klaw_rec::recpkl::P::from_json(l.get("sha256").unwrap_or(&Value::Null));
            let cs = klaw_rec::recpkl::ctx_sig(l, Some(&chains), None)?;
            let sig = klaw_rec::recpkl::P::Str(sem::law_input_sig(l));
            let hit = !vol
                && idx.map.get(&lid)
                    == Some(&klaw_rec::recpkl::P::Tuple(vec![
                        sha.clone(),
                        cs.clone(),
                        sig.clone(),
                    ]))
                && klaw_rec::recpkl::rec_path(&rec_dir, &lid).exists()
                && sem_dir.join(format!("{lid}.jsonl")).exists();
            if !hit {
                if !vol {
                    rec_meta.insert(lid.clone(), (sha, cs, sig));
                } else if idx.map.contains_key(&lid) {
                    rec_drop.push(lid.clone());
                }
                rec_todo.insert(lid);
            }
        }
        Some(idx)
    } else {
        None
    };

    let rec_out = if cache_dir.is_some() {
        Some(RecOut {
            dir: &rec_dir,
            ver: &rec_ver,
            todo: &rec_todo,
        })
    } else {
        None
    };
    let senv = SemEnv {
        sem_dir: &sem_dir,
        version: sem_ver,
        style: Style::Orjson,
        chains: Some(&chains),
        knp: None,
        ord_deleg: None,
        rec: rec_out,
        compute_penalty: false,
    };

    let mut shard_writers: HashMap<(&'static str, u32), BufWriter<File>> = HashMap::new();
    let mut typing_bytes: Vec<u8> = Vec::new();
    let mut total = Total::default();
    let errors: IndexMap<String, String> = IndexMap::new();

    for l in &laws {
        if l.get("context").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let w = sem::worker(l, &senv);
        if let Some(err) = w.err {
            return Err(format!("sem::worker error: {err}"));
        }
        if w.cached {
            counters.sem_law_hits += 1;
        }
        let st =
            w.st.as_ref()
                .ok_or_else(|| "missing sem state".to_string())?;
        // st.expired 와 w.expired 는 같은 수의 두 사본이라 어긋나면 오류다 (#19).
        klaw_sem::total::check_st_expired(st, &w.expired.map(|(_, n)| n))?;
        total.absorb(st)?;
        for (nm, nx) in w.expired {
            if nx > 0 {
                *total.expired.entry(nm.to_string()).or_insert(0) += nx;
            }
        }
        for (kind, n, b) in w.shard_lines {
            if !shard_writers.contains_key(&(kind, n)) {
                let f = File::create(shards_dir.join(format!("{kind}-{n:02}.jsonl")))
                    .map_err(|e| e.to_string())?;
                shard_writers.insert((kind, n), BufWriter::new(f));
            }
            let f = shard_writers
                .get_mut(&(kind, n))
                .ok_or_else(|| format!("missing shard writer for {kind}-{n:02}"))?;
            f.write_all(&b).map_err(|e| e.to_string())?;
        }
        for t in w.typing {
            typing_bytes.extend_from_slice(&pyjson::line(&t, Style::Std));
        }
    }
    for (_, mut f) in shard_writers {
        f.flush().map_err(|e| e.to_string())?;
    }
    if let Some(mut idx) = rec_index.take() {
        let mut dirty = false;
        for lid in rec_drop {
            if idx.map.shift_remove(&lid).is_some() {
                dirty = true;
            }
        }
        for (lid, (sha, cs, sig)) in rec_meta {
            idx.map
                .insert(lid, klaw_rec::recpkl::P::Tuple(vec![sha, cs, sig]));
            dirty = true;
        }
        if dirty {
            idx.save(&rec_idx_path)?;
        }
    }

    // Checked junyong lines 추출 후 propagate_with_stats 실행
    let checked_jy: Vec<Value> = jlines
        .iter()
        .map(|ln| {
            let checked = checked_by_line
                .get(ln)
                .ok_or_else(|| format!("junyong line missing from refs: {ln}"))?;
            serde_json::from_str::<Value>(checked).map_err(|e| e.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let byid: HashSet<String> = briefs
        .iter()
        .filter(|b| !b.context)
        .map(|b| b.id.clone())
        .collect();
    let jy_edges = junyong::edges(&checked_jy, &byid)?;
    let mut src_laws = HashMap::new();
    let mut dst_expired = HashMap::new();
    for l in &laws {
        if l.get("context").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let id = klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null));
        let exp =
            klaw_rec::rec::parse_expired(l.get("expired")).map_err(|e| format!("{id}: {e}"))?;
        if !exp.is_empty() {
            dst_expired.insert(id.clone(), exp);
        }
        src_laws.insert(id, l.clone());
    }
    let jy_cache = cache_dir.map(|c| c.join("junyong"));
    let jenv = JunyongEnv {
        out: &sem_work_root,
        style: Style::Orjson,
        chains: Some(&chains),
        ord_deleg: None,
        knp: None,
        cache_dir: jy_cache.as_deref(),
        knp_sig: "none",
    };
    let jy_stats = junyong::propagate_with_stats(&jy_edges, &src_laws, &dst_expired, &jenv)?;
    counters.junyong_edge_hits = jy_stats.edge_hits;

    let cov_val = coverage(&total, &errors, sem_ver, false)?;
    let cov_bytes = pyjson::indent1(&cov_val);

    let mut artifacts: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    artifacts.insert("refs.jsonl".into(), refs_buf.into_bytes());
    artifacts.insert("deleg.jsonl".into(), deleg_buf.into_bytes());
    artifacts.insert("junyong.jsonl".into(), jun_buf.into_bytes());
    artifacts.insert("annex.jsonl".into(), annex_buf.into_bytes());
    artifacts.insert("faults.jsonl".into(), faults_buf.into_bytes());
    artifacts.insert("refs.checked.jsonl".into(), refs_checked_buf.into_bytes());
    artifacts.insert("chains.json".into(), chains_bytes);
    artifacts.insert("typing.jsonl".into(), typing_bytes);
    artifacts.insert("coverage.json".into(), cov_bytes);

    let audit_p = sem_work_root.join("junyong_audit.jsonl");
    if audit_p.is_file() {
        artifacts.insert(
            "junyong_audit.jsonl".into(),
            fs::read(&audit_p).map_err(|e| e.to_string())?,
        );
    }
    let mut shard_entries: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(&shards_dir).map_err(|e| e.to_string())? {
        let p = entry.map_err(|e| e.to_string())?.path();
        let is_meta = p
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| n.starts_with('_'));
        if !is_meta && p.extension().and_then(|s| s.to_str()) == Some("jsonl") {
            shard_entries.push(p);
        }
    }
    shard_entries.sort();
    for sp in shard_entries {
        let nm = sp
            .file_name()
            .ok_or_else(|| format!("invalid shard file path: {}", sp.display()))?
            .to_string_lossy()
            .into_owned();
        artifacts.insert(
            format!("shards/{nm}"),
            fs::read(&sp).map_err(|e| e.to_string())?,
        );
    }

    Ok((artifacts, counters))
}

fn compare_artifact_maps(
    clean: &BTreeMap<String, Vec<u8>>,
    incr: &BTreeMap<String, Vec<u8>>,
) -> (bool, Option<String>, usize) {
    let all_keys: BTreeSet<&String> = clean.keys().chain(incr.keys()).collect();
    for k in &all_keys {
        match (clean.get(*k), incr.get(*k)) {
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) => {
                return (
                    false,
                    Some(format!(
                        "{k}: 바이트 불일치 (clean={}B, incr={}B)",
                        a.len(),
                        b.len()
                    )),
                    all_keys.len(),
                );
            }
            (Some(_), None) => {
                return (
                    false,
                    Some(format!("{k}: 증분 실행에서 파일 누락")),
                    all_keys.len(),
                );
            }
            (None, Some(_)) => {
                return (
                    false,
                    Some(format!("{k}: 증분 실행에서 여분 파일 생성")),
                    all_keys.len(),
                );
            }
            (None, None) => {}
        }
    }
    (true, None, all_keys.len())
}

#[allow(clippy::too_many_arguments)]
fn make_law(
    id: &str,
    sha: &str,
    name: &str,
    kind: &str,
    org: &str,
    effective: &str,
    articles: Vec<Value>,
    context: bool,
) -> Value {
    json!({
        "id": id,
        "sha256": sha,
        "name": name,
        "kind": kind,
        "org": org,
        "effective": effective,
        "context": context,
        "annex_known": true,
        "annexes": [],
        "addendum": "",
        "addendum_date": "",
        "base_date": effective,
        "articles": articles
    })
}

fn art(code: i64, title: &str, text: &str) -> Value {
    json!({
        "code": code,
        "title": title,
        "text": text,
        "deleted": false,
        "paras": []
    })
}

/// `run_pipeline_snapshot` 실행 시간(마이크로초, 최소 1)을 함께 돌려준다.
fn timed_pipeline_snapshot(
    laws: &[Value],
    date: &str,
    out_dir: &Path,
    cache_dir: Option<&Path>,
) -> Result<(BTreeMap<String, Vec<u8>>, StageCacheCounters, u64), String> {
    let start = Instant::now();
    let (map, hits) = run_pipeline_snapshot(laws, date, out_dir, cache_dir)?;
    let elapsed_us = u64::try_from(start.elapsed().as_micros())
        .unwrap_or(u64::MAX)
        .max(1);
    Ok((map, hits, elapsed_us))
}

fn verify_scenario(
    work_root: &Path,
    id: &str,
    desc: &str,
    base_laws: &[Value],
    base_date: &str,
    mutated_laws: &[Value],
    mutated_date: &str,
) -> Result<ScenarioVerdict, String> {
    let sc_dir = work_root.join(id);
    let cache_dir = sc_dir.join("cache");
    let warm_out = sc_dir.join("warm_out");
    let incr_out = sc_dir.join("incr_out");
    let clean_out = sc_dir.join("clean_out");

    // 1. 초기 스냅샷으로 영속 캐시 예열 후 $out 삭제 재실행까지 시뮬레이션
    let _ = run_pipeline_snapshot(base_laws, base_date, &warm_out, Some(&cache_dir))?;
    let _ = fs::remove_dir_all(&warm_out);

    // 2. 변이 스냅샷을 영속 캐시 위로 증분 실행 (예열 시간은 배수에서 제외)
    // 측정 한계: 예열 → 증분 → 클린 순서로 각 1회만 재는 단일 표본이라,
    // 클린이 증분 직후의 페이지 캐시 이득을 볼 수 있고 표본 지터가 그대로
    // 배수가 된다. 실코퍼스 게이트 판정에 쓰기 전에는 순서 교차·반복
    // 측정의 중앙값으로 다시 재야 한다(반복 옵션은 이 계측기 범위 밖).
    let (incr_map, hits, incremental_elapsed_us) =
        timed_pipeline_snapshot(mutated_laws, mutated_date, &incr_out, Some(&cache_dir))?;

    // 3. 변이 스냅샷을 캐시 없는 클린 디렉터리에서 전수 실행
    let (clean_map, _, clean_elapsed_us) =
        timed_pipeline_snapshot(mutated_laws, mutated_date, &clean_out, None)?;

    let (zero_diff, first_mismatch, files_compared) = compare_artifact_maps(&clean_map, &incr_map);
    Ok(ScenarioVerdict {
        id: id.into(),
        description: desc.into(),
        files_compared,
        zero_diff,
        first_mismatch,
        cache_hits: hits,
        incremental_elapsed_us,
        clean_elapsed_us,
        speedup_milli: speedup_milli(clean_elapsed_us, incremental_elapsed_us),
    })
}

/// `#388` Part 3 게이트 G1 의 8종 변이 시나리오 전체를 실행하고 바이트 0-Diff 를 검증한다.
pub fn run_g1_suite(work_root: &Path) -> Result<G1SuiteReport, String> {
    let _ = fs::remove_dir_all(work_root);
    fs::create_dir_all(work_root).map_err(|e| e.to_string())?;

    let base_corpus = vec![
        make_law(
            "000100",
            "sha_100_v1",
            "안전기본법",
            "법률",
            "행정안전부",
            "20250101",
            vec![
                art(1000, "목적", "제1조(목적) 이 법은 안전 관리에 필요한 사항을 규정함을 목적으로 한다."),
                art(2000, "보존", "제2조(보존) 관리자는 점검 기록을 3년간 보존하여야 한다."),
                art(3000, "위임", "제3조(위임) 세부 기준은 대통령령으로 정한다."),
            ],
            false,
        ),
        make_law(
            "000200",
            "sha_200_v1",
            "안전기본법 시행령",
            "대통령령",
            "행정안전부",
            "20250101",
            vec![
                art(1000, "범위", "제1조(범위) 「안전기본법」 제1조부터 제3조까지 및 「미편입외부법」 제2조에 따른다."),
                art(2000, "준용", "제2조(준용) 「안전기본법」 제2조를 준용한다. 이 경우 \"관리자\"는 \"시설운영자\"로 본다."),
            ],
            false,
        ),
        make_law(
            "000300",
            "sha_300_v1",
            "초ㆍ중등안전규정",
            "훈령",
            "교육부",
            "20250101",
            vec![art(1000, "보고", "제1조(보고) 학교장은 매년 실적을 장관에게 보고하여야 한다.")],
            false,
        ),
        make_law(
            "000401",
            "sha_401_v1",
            "시설안전조례",
            "조례",
            "서울특별시",
            "20250101",
            vec![art(1000, "준용", "제1조(준용) 「초·중등안전규정」 제1조를 준용한다. 이 경우 \"학교장\"은 \"시장\"으로 본다.")],
            false,
        ),
        make_law(
            "000402",
            "sha_402_v1",
            "시설안전조례",
            "조례",
            "부산광역시",
            "20250101",
            vec![art(1000, "점검", "제1조(점검) 「시설안전조례」 제1조에도 불구하고 시장은 반기마다 점검하여야 한다.")],
            false,
        ),
    ];

    let mut scenarios = Vec::with_capacity(8);

    // S1: 단일 조문 수정
    let mut s1 = base_corpus.clone();
    s1[0] = make_law(
        "000100",
        "sha_100_s1",
        "안전기본법",
        "법률",
        "행정안전부",
        "20250101",
        vec![
            art(
                1000,
                "목적",
                "제1조(목적) 이 법은 안전 관리에 필요한 사항을 규정함을 목적으로 한다.",
            ),
            art(
                2000,
                "보존",
                "제2조(보존) 관리자는 점검 기록을 5년간 보존하여야 한다.",
            ),
            art(3000, "위임", "제3조(위임) 세부 기준은 대통령령으로 정한다."),
        ],
        false,
    );
    scenarios.push(verify_scenario(
        work_root,
        "S1_article_edit",
        "단일 법령 조문 수정 시 조문 슬라이스 재사용 및 0-Diff",
        &base_corpus,
        "20260601",
        &s1,
        "20260601",
    )?);

    // S2: 조문 추가 및 삭제 (범위 인용 live_labels 변동 포함)
    let mut s2 = base_corpus.clone();
    s2[0] = make_law(
        "000100",
        "sha_100_s2",
        "안전기본법",
        "법률",
        "행정안전부",
        "20250101",
        vec![
            art(
                1000,
                "목적",
                "제1조(목적) 이 법은 안전 관리에 필요한 사항을 규정함을 목적으로 한다.",
            ),
            art(
                1002,
                "정의",
                "제1조의2(정의) 관리자란 안전 총괄 책임자를 말한다.",
            ),
            art(
                2000,
                "보존",
                "제2조(보존) 관리자는 점검 기록을 3년간 보존하여야 한다.",
            ),
        ],
        false,
    );
    scenarios.push(verify_scenario(
        work_root,
        "S2_article_add_delete",
        "중간 조문 추가·말미 조문 삭제 및 범위 인용 확장 무효화 0-Diff",
        &base_corpus,
        "20260601",
        &s2,
        "20260601",
    )?);

    // S3: 개명 / org 변경 / 가운뎃점 fold_id 충돌
    let mut s3 = base_corpus.clone();
    s3.push(make_law(
        "000399",
        "sha_399_s3",
        "초・중등안전규정",
        "훈령",
        "보건복지부",
        "20250101",
        vec![art(1000, "목적", "제1조(목적) 지침을 정한다.")],
        false,
    ));
    s3[3]["org"] = json!("");
    s3[3]["sha256"] = json!("sha_401_empty_org");
    s3[4]["org"] = json!("");
    s3[4]["sha256"] = json!("sha_402_empty_org");
    scenarios.push(verify_scenario(
        work_root,
        "S3_rename_org_dot_fold",
        "가운뎃점 fold_id 충돌 및 빈 org 덮어쓰기 전환 0-Diff",
        &base_corpus,
        "20260601",
        &s3,
        "20260601",
    )?);

    // S4: 준용 대상 수정 + 선두 준용 간선 신설로 serial 재번호 부여
    let mut s4 = base_corpus.clone();
    s4[0]["sha256"] = json!("sha_100_s4");
    s4[0]["articles"][1] = art(
        2000,
        "보존",
        "제2조(보존) 관리자는 점검 기록을 10년간 보존하여야 한다.",
    );
    s4.insert(
        0,
        make_law(
            "000050",
            "sha_050_s4",
            "선두준용법",
            "법률",
            "행정안전부",
            "20250101",
            vec![art(
                1000,
                "준용",
                "제1조(준용) 「초ㆍ중등안전규정」 제1조를 준용한다. 이 경우 \"학교장\"은 \"원장\"으로 본다.",
            )],
            false,
        ),
    );
    scenarios.push(verify_scenario(
        work_root,
        "S4_junyong_target_edit",
        "피준용 조문 수정 및 선두 준용 간선 추가 시 serial 재부여 0-Diff",
        &base_corpus,
        "20260601",
        &s4,
        "20260601",
    )?);

    // S5: 피준용 만료 기한(expiry) 및 호출 법령 메타 수정
    // mark 는 생산자(klaw-xml)의 Option<[연, 월, 일]> 정본 형식을 따른다. 개정 표시가
    // 없으면 null 이며, 문자열 같은 비정본 값은 klaw-check 가 명시 오류로 거부한다 (#862).
    let mut s5 = base_corpus.clone();
    s5[0]["sha256"] = json!("sha_100_s5");
    s5[0].as_object_mut().unwrap().insert(
        "expiry".into(),
        json!({"targets": [{"art": 2000, "para": 0, "item": 0, "prom": [2025, 1, 1], "expires": [2026, 1, 1], "mark": null}]}),
    );
    scenarios.push(verify_scenario(
        work_root,
        "S5_junyong_dst_expiry_meta",
        "피준용 조항 부칙 효력 기한 만료 전파 0-Diff",
        &base_corpus,
        "20260601",
        &s5,
        "20260601",
    )?);

    // S6: --date 기준일 변경 (future 조문 시행 도래 + date_adjust 등급 전환)
    let mut s6_base = base_corpus.clone();
    s6_base[0]["sha256"] = json!("sha_100_s6");
    s6_base[0]["articles"].as_array_mut().unwrap().push(json!({
        "code": 4000,
        "title": "미래의무",
        "text": "제4조(미래의무) 관리자는 특별점검표를 비치하여야 한다.",
        "deleted": false,
        "effective": "20260901",
        "paras": []
    }));
    scenarios.push(verify_scenario(
        work_root,
        "S6_date_advance_future_flip",
        "--date 기준일 변경 시 동일 sha256 내 future 조문 해제 0-Diff",
        &s6_base,
        "20260601",
        &s6_base,
        "20261201",
    )?);

    // S7: external -> ok 신규 법령 편입 및 시행령 delegationUnreceived 해소
    let mut s7 = base_corpus.clone();
    s7[1]["sha256"] = json!("sha_200_s7");
    s7[1]["articles"][0] = art(
        1000,
        "범위",
        "제1조(범위) 「안전기본법」 제3조 및 「미편입외부법」 제2조에 따른다.",
    );
    s7.push(make_law(
        "000500",
        "sha_500_s7",
        "미편입외부법",
        "법률",
        "행정안전부",
        "20250101",
        vec![art(
            2000,
            "기준",
            "제2조(기준) 장관은 기준을 고시하여야 한다.",
        )],
        false,
    ));
    scenarios.push(verify_scenario(
        work_root,
        "S7_external_to_ok",
        "코퍼스 밖 인용(external->ok) 편입 및 대통령령 위임 수령 전환 0-Diff",
        &base_corpus,
        "20260601",
        &s7,
        "20260601",
    )?);

    // S8: ordin 다중 샤드(p00, p01) 교차 문맥 인용 및 병합 0-Diff
    {
        let sc_dir = work_root.join("S8_ordin_multishard_merge");
        let p00_cache = sc_dir.join("cache_p00");
        let p01_cache = sc_dir.join("cache_p01");

        let ord_a_v1 = make_law(
            "900001",
            "sha_oa_v1",
            "갑시 안전조례",
            "조례",
            "갑시",
            "20250101",
            vec![art(
                1000,
                "준용",
                "제1조 「을시 안전조례」 제1조 및 「안전기본법」 제2조에 따른다.",
            )],
            false,
        );
        let ord_b_v1 = make_law(
            "900002",
            "sha_ob_v1",
            "을시 안전조례",
            "조례",
            "을시",
            "20250101",
            vec![art(
                1000,
                "의무",
                "제1조 시장은 매년 안전계획을 수립하여야 한다.",
            )],
            false,
        );
        let as_ctx = |mut l: Value| -> Value {
            l["context"] = Value::Bool(true);
            l
        };
        let law_ctx = as_ctx(base_corpus[0].clone());

        let p00_v1 = vec![ord_a_v1.clone(), law_ctx.clone(), as_ctx(ord_b_v1.clone())];
        let p01_v1 = vec![ord_b_v1.clone(), law_ctx.clone(), as_ctx(ord_a_v1.clone())];
        let _ = run_pipeline_snapshot(&p00_v1, "20260601", &sc_dir.join("w0"), Some(&p00_cache))?;
        let _ = run_pipeline_snapshot(&p01_v1, "20260601", &sc_dir.join("w1"), Some(&p01_cache))?;

        // 을시 조례에 제2조 추가 + 갑시 조례가 새로 신설된 을시 조례 제2조를 교차 샤드 인용
        let ord_b_v2 = make_law(
            "900002",
            "sha_ob_v2",
            "을시 안전조례",
            "조례",
            "을시",
            "20250101",
            vec![
                art(
                    1000,
                    "의무",
                    "제1조 시장은 매년 안전계획을 수립하여야 한다.",
                ),
                art(2000, "점검", "제2조 시장은 분기별 점검을 실시하여야 한다."),
            ],
            false,
        );
        let ord_a_v2 = make_law(
            "900001",
            "sha_oa_v2",
            "갑시 안전조례",
            "조례",
            "갑시",
            "20250101",
            vec![art(
                1000,
                "준용",
                "제1조 「을시 안전조례」 제2조 및 「안전기본법」 제2조에 따른다.",
            )],
            false,
        );
        let p00_v2 = vec![ord_a_v2.clone(), law_ctx.clone(), as_ctx(ord_b_v2.clone())];
        let p01_v2 = vec![ord_b_v2.clone(), law_ctx, as_ctx(ord_a_v2)];

        let (inc0, h0, inc0_us) =
            timed_pipeline_snapshot(&p00_v2, "20260601", &sc_dir.join("i0"), Some(&p00_cache))?;
        let (inc1, h1, inc1_us) =
            timed_pipeline_snapshot(&p01_v2, "20260601", &sc_dir.join("i1"), Some(&p01_cache))?;
        let (cln0, _, cln0_us) =
            timed_pipeline_snapshot(&p00_v2, "20260601", &sc_dir.join("c0"), None)?;
        let (cln1, _, cln1_us) =
            timed_pipeline_snapshot(&p01_v2, "20260601", &sc_dir.join("c1"), None)?;
        // 다중 샤드는 샤드별 실행 시간의 합으로 배수를 낸다(순차 실행 기준).
        let incremental_elapsed_us = inc0_us.saturating_add(inc1_us);
        let clean_elapsed_us = cln0_us.saturating_add(cln1_us);

        let mut merged_inc = BTreeMap::new();
        let mut merged_cln = BTreeMap::new();
        for (k, v) in inc0 {
            merged_inc.insert(format!("p00/{k}"), v);
        }
        for (k, v) in inc1 {
            merged_inc.insert(format!("p01/{k}"), v);
        }
        for (k, v) in cln0 {
            merged_cln.insert(format!("p00/{k}"), v);
        }
        for (k, v) in cln1 {
            merged_cln.insert(format!("p01/{k}"), v);
        }
        let (zd, fm, fc) = compare_artifact_maps(&merged_cln, &merged_inc);
        scenarios.push(ScenarioVerdict {
            id: "S8_ordin_multishard_merge".into(),
            description: "자치법규 p00·p01 다중 샤드 교차 인용 및 병합 0-Diff".into(),
            files_compared: fc,
            zero_diff: zd,
            first_mismatch: fm,
            cache_hits: StageCacheCounters {
                resolve_hits: h0.resolve_hits + h1.resolve_hits,
                check_compact_hits: h0.check_compact_hits + h1.check_compact_hits,
                sem_law_hits: h0.sem_law_hits + h1.sem_law_hits,
                junyong_edge_hits: h0.junyong_edge_hits + h1.junyong_edge_hits,
            },
            incremental_elapsed_us,
            clean_elapsed_us,
            speedup_milli: speedup_milli(clean_elapsed_us, incremental_elapsed_us),
        });
    }

    let passed_scenarios = scenarios.iter().filter(|s| s.zero_diff).count();
    let all_zero_diff = passed_scenarios == scenarios.len();
    let total_incremental_elapsed_us = scenarios
        .iter()
        .map(|s| s.incremental_elapsed_us)
        .fold(0u64, u64::saturating_add);
    let total_clean_elapsed_us = scenarios
        .iter()
        .map(|s| s.clean_elapsed_us)
        .fold(0u64, u64::saturating_add);
    Ok(G1SuiteReport {
        total_scenarios: scenarios.len(),
        passed_scenarios,
        all_zero_diff,
        overall_speedup_milli: speedup_milli(total_clean_elapsed_us, total_incremental_elapsed_us),
        total_incremental_elapsed_us,
        total_clean_elapsed_us,
        scenarios,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue2_junyong_matching_is_content_based_not_line_number() {
        // 양성: 준용 줄은 refs 안 위치(줄 번호)가 아니라 내용으로 찾는다.
        // refs 차례를 바꿔도 같은 준용 집합이어야 한다(INV-06).
        let jun = ["{\"src\":\"A\"}", "{\"src\":\"B\"}"];
        let refs1 = ["{\"src\":\"X\"}", "{\"src\":\"A\"}", "{\"src\":\"B\"}"];
        let refs2 = ["{\"src\":\"B\"}", "{\"src\":\"X\"}", "{\"src\":\"A\"}"];
        let a = junyong_line_set(&jun, &refs1).unwrap();
        let b = junyong_line_set(&jun, &refs2).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.len(), 2);
        // 음성: refs 에 없는 준용 줄은 침묵 통과하지 않고 오류다(INV-03).
        let err = junyong_line_set(&["{\"src\":\"Z\"}"], &refs1).unwrap_err();
        assert!(err.contains("junyong line missing from refs"), "{err}");
        // 음성: 준용이 비면 빈 집합이다(없는 준용을 만들지 않는다).
        assert!(junyong_line_set(&[], &refs1).unwrap().is_empty());
    }

    #[test]
    fn issue2_junyong_duplicate_ref_lines_flag_first_occurrence_only() {
        // #107 validNB: 같은 내용의 refs 줄이 여럿이면 첫 등장만 준용이다.
        // 양성: 중복된 준용 줄은 첫 자리만 표시되고 뒤 중복은 표시되지 않는다.
        let a = "{\"src\":\"A\"}";
        let b = "{\"src\":\"B\"}";
        let jun_set = junyong_line_set(&[a], &[a, a, b, a]).unwrap();
        assert_eq!(
            junyong_flags(&jun_set, &[a, a, b, a]),
            vec![true, false, false, false]
        );
        // 양성: 준용 줄이 뒤에서 처음 등장하면 그 자리만 표시된다.
        let jun_set_b = junyong_line_set(&[b], &[a, b, b]).unwrap();
        assert_eq!(
            junyong_flags(&jun_set_b, &[a, b, b]),
            vec![false, true, false]
        );
        // 음성: 준용이 비면 중복이 있어도 어느 줄도 표시되지 않는다(INV-03).
        let empty = junyong_line_set(&[], &[a, a]).unwrap();
        assert_eq!(junyong_flags(&empty, &[a, a]), vec![false, false]);
        // 음성: 준용 목록에 같은 줄이 두 번 와도 집합은 하나라 표시는 한 번뿐이다.
        let dup_jun = junyong_line_set(&[a, a], &[a, a]).unwrap();
        assert_eq!(dup_jun.len(), 1);
        assert_eq!(junyong_flags(&dup_jun, &[a, a]), vec![true, false]);
    }

    #[test]
    fn gate_g1_all_8_mutation_scenarios_produce_byte_zero_diff() {
        let dir = std::env::temp_dir().join(format!("klaw_g1_suite_{}", std::process::id()));
        let rep = run_g1_suite(&dir).expect("G1 suite execution failed");
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(rep.total_scenarios, 8);
        let mut total_cache_hits = 0usize;
        for sc in &rep.scenarios {
            assert!(
                sc.zero_diff,
                "G1 scenario {} failed 0-Diff: {:?}",
                sc.id, sc.first_mismatch
            );
            assert!(sc.files_compared >= 10);
            total_cache_hits += sc.cache_hits.resolve_hits
                + sc.cache_hits.check_compact_hits
                + sc.cache_hits.sem_law_hits
                + sc.cache_hits.junyong_edge_hits;
        }
        assert!(
            total_cache_hits > 0,
            "expected incremental cache hits across G1 suite"
        );
        assert!(rep.all_zero_diff);
        for sc in &rep.scenarios {
            let sc_hits = sc.cache_hits.resolve_hits
                + sc.cache_hits.check_compact_hits
                + sc.cache_hits.sem_law_hits
                + sc.cache_hits.junyong_edge_hits;
            assert!(
                sc_hits > 0,
                "expected incremental cache hits in scenario {} (got 0)",
                sc.id
            );
            if sc.id != "S8_ordin_multishard_merge" {
                assert!(
                    sc.cache_hits.resolve_hits > 0 && sc.cache_hits.sem_law_hits > 0,
                    "scenario {} expected resolve and sem cache hits, got {:?}",
                    sc.id,
                    sc.cache_hits
                );
            }
            // S6은 날짜가 바뀌어 check 골격 캐시가 무효화된다.
            if sc.id != "S6_date_advance_future_flip" {
                assert!(
                    sc.cache_hits.check_compact_hits > 0,
                    "scenario {} expected check cache hits, got {:?}",
                    sc.id,
                    sc.cache_hits
                );
            }
            if sc.id == "S4_junyong_target_edit" || sc.id == "S5_junyong_dst_expiry_meta" {
                assert!(
                    sc.cache_hits.junyong_edge_hits > 0,
                    "scenario {} expected junyong edge cache hits, got {:?}",
                    sc.id,
                    sc.cache_hits
                );
            }
            if sc.id == "S8_ordin_multishard_merge" {
                assert!(
                    sc.cache_hits.check_compact_hits > 0,
                    "scenario {} expected check compact cache hits, got {:?}",
                    sc.id,
                    sc.cache_hits
                );
            }
        }

        // 증분 배수 리포트: 측정값이 있고 배수가 시간 비율과 일치해야 한다.
        // 합성 소형 코퍼스라 배수 자체의 하한(1배 초과 등)은 단언하지 않는다.
        let mut sum_incr = 0u64;
        let mut sum_clean = 0u64;
        for sc in &rep.scenarios {
            assert!(sc.incremental_elapsed_us > 0, "{}", sc.id);
            assert!(sc.clean_elapsed_us > 0, "{}", sc.id);
            assert_eq!(
                sc.speedup_milli,
                speedup_milli(sc.clean_elapsed_us, sc.incremental_elapsed_us),
                "{}",
                sc.id
            );
            sum_incr += sc.incremental_elapsed_us;
            sum_clean += sc.clean_elapsed_us;
        }
        assert_eq!(rep.total_incremental_elapsed_us, sum_incr);
        assert_eq!(rep.total_clean_elapsed_us, sum_clean);
        assert_eq!(
            rep.overall_speedup_milli,
            speedup_milli(sum_clean, sum_incr)
        );
    }

    #[test]
    fn speedup_milli_is_clean_over_incremental_times_1000() {
        assert_eq!(speedup_milli(10_000, 1_000), 10_000); // 10.000배
        assert_eq!(speedup_milli(1_000, 2_000), 500); // 증분이 더 느리면 1배 미만
        assert_eq!(speedup_milli(1_000, 0), 0); // 0 나눗셈 방지
        assert_eq!(speedup_milli(0, 1_000), 0);
        assert_eq!(speedup_milli(u64::MAX, 1), u64::MAX); // 포화, 패닉 없음
                                                          // u128 중간 계산: 먼저 u64로 잘리면 u64::MAX / 2 가 되는 경계도 정확히 포화한다.
        assert_eq!(speedup_milli(u64::MAX, 2), u64::MAX);
        assert_eq!(speedup_milli(u64::MAX / 500, 2), u64::MAX - 115);
    }

    #[test]
    fn old_report_json_without_timing_fields_deserializes() {
        // 계측 필드 추가 전 리포트 JSON: 새 6개 필드가 없어도 기본값 0으로 읽힌다.
        let old = r#"{
            "total_scenarios": 1,
            "passed_scenarios": 1,
            "all_zero_diff": true,
            "scenarios": [{
                "id": "S1",
                "description": "d",
                "files_compared": 3,
                "zero_diff": true,
                "first_mismatch": null,
                "cache_hits": {
                    "resolve_hits": 0,
                    "check_compact_hits": 0,
                    "sem_law_hits": 0,
                    "junyong_edge_hits": 0
                }
            }]
        }"#;
        let rep: G1SuiteReport = serde_json::from_str(old).expect("old report");
        assert_eq!(rep.total_incremental_elapsed_us, 0);
        assert_eq!(rep.total_clean_elapsed_us, 0);
        assert_eq!(rep.overall_speedup_milli, 0);
        assert_eq!(rep.scenarios[0].incremental_elapsed_us, 0);
        assert_eq!(rep.scenarios[0].clean_elapsed_us, 0);
        assert_eq!(rep.scenarios[0].speedup_milli, 0);
    }

    #[test]
    fn disabling_resolve_witness_check_fails_on_target_mutation_956() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static TEST_SEQ: AtomicU64 = AtomicU64::new(0);
        struct TempClean(PathBuf);
        impl Drop for TempClean {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("klaw_g1_wit_neg_{}_{}", std::process::id(), seq));
        let _ = fs::remove_dir_all(&dir);
        let _guard = TempClean(dir.clone());
        let cache = dir.join("cache");

        // v1: 갑법이 을법 제1조~제2조를 범위 인용하고, 을법에는 제1조와 제2조만 존재한다.
        // v2: 을법 중간에 제1조의2(code=1002)가 신설되면 범위 인용 전개 결과가 바뀌어야 한다.
        let law_a = make_law(
            "100001",
            "sha_a_v1",
            "갑법",
            "법률",
            "",
            "20250101",
            vec![art(
                1000,
                "인용",
                "제1조 「을법」 제1조부터 제2조까지에 따른다.",
            )],
            false,
        );
        let law_b_v1 = make_law(
            "100002",
            "sha_b_v1",
            "을법",
            "법률",
            "",
            "20250101",
            vec![
                art(1000, "정의", "제1조(정의) 정의."),
                art(2000, "보존", "제2조(보존) 보존."),
            ],
            false,
        );
        let law_b_v2 = make_law(
            "100002",
            "sha_b_v2",
            "을법",
            "법률",
            "",
            "20250101",
            vec![
                art(1000, "정의", "제1조(정의) 정의."),
                art(1002, "추가", "제1조의2(추가) 중간 신설 조항."),
                art(2000, "보존", "제2조(보존) 보존."),
            ],
            false,
        );

        let v1 = vec![law_a.clone(), law_b_v1];
        let v2 = vec![law_a, law_b_v2];

        // 1) 캐시 워밍업 (v1)
        run_pipeline_snapshot_opts(&v1, "20260601", &dir.join("warm"), Some(&cache), true)
            .expect("warmup");
        // 버전 디렉터리(`<cache>/resolve/resolve_v_<hash>`), 2자리 샤딩 경로, annex=true 키,
        // CachedResolveLaw(counts 포함) 스키마가 실제 klaw-build·klaw-resolve 프로덕션 계약과
        // 100% 일치하는지 검증한다 (INV-01).
        let ver_dir = cache.join("resolve").join(resolve_cache_version_dir());
        assert!(
            ver_dir.is_dir(),
            "resolve cache must live under <cache>/resolve/<version_dir>"
        );
        assert!(
            !cache.join(resolve_cache_version_dir()).exists(),
            "version dir without the resolve stage dir must not be created"
        );
        let dated_v1 = apply_date_marks(v1.clone(), "20260601").expect("date marks");
        let law_a_line = serde_json::to_string(&dated_v1[0]).expect("serialize law_a");
        let expected_sharded_path = resolve_cache_entry_path(&ver_dir, false, true, &law_a_line);
        assert!(
            expected_sharded_path.is_file(),
            "expected sharded annex=true cache entry at {}",
            expected_sharded_path.display()
        );
        assert!(
            expected_sharded_path
                .to_string_lossy()
                .contains("/laws/env1/"),
            "resolve law cache must live under the versioned laws/env1 subdirectory: {}",
            expected_sharded_path.display()
        );
        let raw_envelope = fs::read(&expected_sharded_path).unwrap();
        assert_eq!(
            &raw_envelope[..8],
            b"KLWRL01\0",
            "resolve law cache must be KLWRL01-enveloped"
        );
        // annex=false 키로는 항목이 섞이지 않아야 한다 (음성 대조).
        let non_annex_path = resolve_cache_entry_path(&ver_dir, false, false, &law_a_line);
        assert!(!non_annex_path.exists());
        let decoded = load_resolve_cache_entry(&expected_sharded_path)
            .expect("enveloped sharded annex=true cache entry must load");
        assert_eq!(
            decoded.counts[0], 2,
            "expected 2 expanded refs in counts[0]"
        );

        // 2) 클린 빌드 (v2)
        let (clean, _) =
            run_pipeline_snapshot_opts(&v2, "20260601", &dir.join("clean"), None, true)
                .expect("clean");
        // 3) 증분 빌드 (v2, 증인 검사 켜짐) -> 0-Diff 통과해야 함
        let (inc_checked, _) =
            run_pipeline_snapshot_opts(&v2, "20260601", &dir.join("inc_on"), Some(&cache), true)
                .expect("inc checked");
        let (zd_on, fm_on, _) = compare_artifact_maps(&clean, &inc_checked);
        assert!(zd_on, "witness check ON must be 0-Diff: {fm_on:?}");

        // 4) 역시험: 증인 검사를 끄고 새 캐시로 v1→v2 실행 -> 반드시 0-Diff 실패해야 함
        let cache_neg = dir.join("cache_neg");
        run_pipeline_snapshot_opts(
            &v1,
            "20260601",
            &dir.join("warm_neg"),
            Some(&cache_neg),
            true,
        )
        .expect("warmup neg");
        let (inc_unchecked, hits_unchecked) = run_pipeline_snapshot_opts(
            &v2,
            "20260601",
            &dir.join("inc_off"),
            Some(&cache_neg),
            false,
        )
        .expect("inc unchecked");
        assert!(
            hits_unchecked.resolve_hits > 0,
            "unchecked negative test must hit stale resolve cache"
        );
        let (zd_off, _, _) = compare_artifact_maps(&clean, &inc_unchecked);
        assert!(
            !zd_off,
            "disabling resolve witness check must fail 0-Diff when target law gains an article"
        );
    }
}
