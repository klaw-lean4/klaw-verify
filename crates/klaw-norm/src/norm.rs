//! check_norm_shard 와 그 도우미(resolved, ref_points_to, cited_parent_arts, deleg_basis, covers_detail, brief …) 포팅.
use crate::py::{arr, dumps, js, py_strip, pyre, strip_all_ws, Obj};
use crate::qty::{iv_intersect, iv_sub, iv_witness_nat, qual_template, quantities_ex, Iv, Win};
use crate::rec::{
    bool_field, dumps_get, field, get_truthy, head_chars, i, int_of, item_of, ksem_label, s,
    str_list,
};
use crate::shard::{Grouped, Kind};
use num_bigint::BigInt;
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::OnceLock;

pub const FIT_WHY: &str =
    "'이 법에 적합' 요건 (같은 법의 금지 조건과 양립 불가, Lean fit_resolves)";
pub const DELEG_WHY: &str = "위임 범위 요건 (위임받은 하위 법령이 정한 범위·기준 안이라는 조건은 그 법령의 금지 조건과 양립 불가, Lean fit_resolves)";
pub const SPECIALIS_WHY: &str =
    "묵시적 특별규정 (요건이 더 구체적인 쪽이 우선, Lean Specialis.subsumes·resolves)";
pub const RESTRICT_WHY: &str = "금지 쪽 한정어 가운데 의무·허용 쪽에 없는 것이 있다: 그 한정어를 만족하지 않는 방법으로 이행하면 둘 다 지킨다 (Lean Restrict.coexist, 한정어 원자를 해석하지 않을 때)";
pub const EXPIRED_WHY: &str = "부칙이 정한 효력 기한이 기준일 전에 지난 조항의 규범이다 (faults.jsonl provisionExpired, 날짜 비교는 Lean Periods.lean)";
pub const RESTRICT_WIN_WHY: &str = "의무·허용의 기간·금액 구간 안에 금지의 구간 밖인 값이 있다: 그 값으로 이행하면 둘 다 지킨다 (Lean Restrict.inW, 증인 값을 커널이 계산)";
const PROVISO_WHY: &str = "같은 항의 단서(다만)";
/// 판단 보류(#952): 충돌로 보고하지 않고 abstained.jsonl 에만 남긴다. 해소(증명)가 아니다.
pub const ABSTAIN_COND_WHY: &str = "판단 보류: 두 규범의 조건이 서로 다르고 어느 쪽도 다른 쪽을 포함하지 않아, 충돌의 증인이 해석하지 않은 두 조건의 동시 성립에 기댄다";
pub const ABSTAIN_RESERVE_WHY: &str = "판단 보류: 금지·무권한 쪽 예외가 '법령·지침에 따른 경우'나 '다른 법령에 따른 경우' 같은 일반 유보뿐이라 상대 규정이 그 예외에 드는지 원자 수준에서 가를 수 없다";
pub const EXCEPTION_WHY: &str =
    "예외 관계(exception_of): 같은 법령 인접 항·인접 조의 조건부 반대 양상이 본칙의 예외로 기록돼 우선한다 (Lean Specialis.yieldTo)";

/// 참·거짓 환경변수(#903): 없거나 비면 기본값, `0`·`false`·`off` 는 끔, 모르는 값은 경고 후 기본값.
fn env_flag(key: &str, default: bool) -> bool {
    match std::env::var(key) {
        Ok(raw) => {
            let t = raw.trim();
            if t.is_empty() {
                return default;
            }
            match t.to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" | "y" | "t" => true,
                "0" | "false" | "no" | "off" | "n" | "f" | "disabled" | "disable" => false,
                _ => {
                    eprintln!("klaw-norm: {key}={t:?} 를 참·거짓으로 해석할 수 없어 기본값({default})을 씁니다");
                    default
                }
            }
        }
        Err(std::env::VarError::NotPresent) => default,
        Err(std::env::VarError::NotUnicode(_)) => {
            eprintln!("klaw-norm: {key} 값이 UTF-8 이 아니어서 기본값({default})을 씁니다");
            default
        }
    }
}

const PAIR_CAP: usize = 20;

struct Rx {
    other_law: Regex,
    lawname: Regex,
    any_lawname: Regex,
    other_statute: Regex,
    rel_law_je: Regex,
    ov_rel_tail: Regex,
    same_art_word: Regex,
    ref_art: Regex,
    ref_para: Regex,
    ref_item: Regex,
    range_sep: Regex,
    fit: Regex,
    anaph: Regex,
}

fn rx() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| Rx {
        other_law: pyre(r"^(?:「|같은\s?(?:법|영|시행령|규칙|시행규칙|조례)|(?:법|영|시행령|규칙|시행규칙|조례)\s*제)"),
        lawname: pyre(r"^「([^」]+)」"),
        any_lawname: pyre(r"「([^」]+)」"),
        other_statute: pyre(r"다른\s*(?:법률|법령|조례|규칙|규정)|관계\s*법령"),
        rel_law_je: pyre(r"^(?:같은\s*)?(법|영|시행령|규칙|시행규칙|조례)\s*제"),
        ov_rel_tail: pyre(r"(?:(?P<deix>이|같은)\s*)?(?P<rk>시행규칙|시행령|법률|법|영|규칙|조례)\s*$"),
        same_art_word: pyre(r"(?:^|[^가-힣0-9])(?:이\s*조|같은\s*조|본조)(?:에|의|\s|$)"),
        ref_art: pyre(r"제(\d+)조(?:의(\d+))?"),
        ref_para: pyre(r"제(\d+)항"),
        ref_item: pyre(r"제(\d+)호(?:의(\d+))?"),
        range_sep: pyre(r"^\s*(?:부터|~|～)\s*$"),
        fit: pyre(r"(?:이|같은)\s*(?P<base>법률|법|시행령|영|시행규칙|규칙|조례)(?:\s*(?P<sub>시행령|시행규칙))?(?:의\s*규정)?에\s*(?:적합(?:한|하면|할|하게)?|맞(?:는|게|으면|을)?|위반되지\s*(?:아니|않)(?:하|한|하는|할|은)?)$"),
        anaph: pyre(r"^(?:이|그)\s?경우"),
    })
}

/// 범위 전개 폭 상한. 실제 법령의 조·항·호 범위보다 훨씬 크되, 손상된
/// 거대 범위가 메모리 폭증으로 이어지지 않게 막는다. 상한을 넘는 범위는
/// 중간 단위를 침묵으로 빠뜨리지 않고 오류로 드러낸다 (#23).
const RANGE_EXPAND_MAX: i128 = 10_000;

/// 조·호 코드 (주번호, 가지번호, 주번호*1000 + 가지번호).
/// i128 을 넘는 번호를 공유 표지(i128::MIN)로 접으면 서로 다른 거대 번호가
/// 같은 코드가 되어 인용·특칙 대조에서 서로를 가리킨 것으로 오판한다.
/// 가지번호 1000 이상도 다음 주번호 코드와 충돌하므로 함께 드러낸다 (#23).
fn art_parts(m: &regex::Captures) -> (i128, i128, i128) {
    let p = |s: &str| -> i128 {
        i128::try_from(crate::py::py_int(s))
            .unwrap_or_else(|_| panic!("조·호 코드가 i128 범위를 넘는다: {s}"))
    };
    let main = p(&m[1]);
    let sub = m.get(2).map_or(0, |g| p(g.as_str()));
    assert!(main >= 1, "조·호 주번호가 1 미만이다: {main}");
    assert!(
        sub < 1000,
        "조·호 가지번호가 코드 자리(1000)를 넘는다: {sub}"
    );
    // `제1조의0`은 가지번호 0이라 `제1조`와 같은 코드로 접힌다.
    assert!(
        m.get(2).is_none() || sub >= 1,
        "조·호 가지번호가 1 미만이다: {sub}"
    );
    let code = main
        .checked_mul(1000)
        .and_then(|a| a.checked_add(sub))
        .unwrap_or_else(|| panic!("조·호 코드가 i128 범위를 넘는다: {main}의{sub}"));
    (main, sub, code)
}

/// `제A조부터 제B조까지`·가지 범위에서 양끝 사이 중간 코드들.
/// 구분자가 범위 표지가 아니면 빈 목록이다. 전개 폭이 상한을 넘으면
/// 중간 단위를 침묵으로 빠뜨리지 않고 드러낸다 (#23).
fn range_mid_codes(
    prev: Option<(usize, i128, i128)>,
    main: i128,
    sub: i128,
    sep: &str,
) -> Vec<i128> {
    let Some((_, pm, ps)) = prev else {
        return Vec::new();
    };
    if !rx().range_sep.is_match(sep) {
        return Vec::new();
    }
    // 역방향 범위는 오타성 인용이다. 끝점만 남겨 침묵으로 접지 않는다.
    assert!(
        (main, sub) >= (pm, ps),
        "역방향 조·호 범위다: {pm}의{ps}부터 {main}의{sub}까지"
    );
    if pm == main {
        // 가지번호는 art_parts 에서 1000 미만으로 검증돼 폭이 상한을 넘을 수 없다.
        return ((ps + 1)..sub).map(|b| pm * 1000 + b).collect();
    }
    assert!(
        main - pm <= RANGE_EXPAND_MAX,
        "범위 전개 상한({RANGE_EXPAND_MAX})을 넘는 조·호 범위다: {pm}부터 {main}까지"
    );
    // 가지번호↔주번호 혼합 끝점(제1조의2부터 제3조까지)도 중간 주번호와
    // 끝점 가지번호 앞 코드를 전개한다. 시작 주번호의 뒤 가지번호와 중간
    // 주번호의 가지번호는 존재 여부를 알 수 없어 열거하지 않는다.
    let mut out: Vec<i128> = ((pm + 1)..main).map(|n| n * 1000).collect();
    out.extend((0..sub).map(|b| main * 1000 + b));
    out
}

/// 인용 문자열에서 모든 조 코드와 `제A조부터 제B조까지` 범위 안의 조 코드를 전개해 돌려준다 (#555).
fn extract_art_codes(t: &str) -> Vec<i128> {
    let r = rx();
    let mut out = Vec::new();
    let mut prev: Option<(usize, i128, i128)> = None;
    for m in r.ref_art.captures_iter(t) {
        let gm = m.get(0).unwrap();
        let (main, sub, code) = art_parts(&m);
        if let Some((pe, _, _)) = prev {
            out.extend(range_mid_codes(prev, main, sub, &t[pe..gm.start()]));
        }
        out.push(code);
        prev = Some((gm.end(), main, sub));
    }
    out
}

fn extract_para_nums(t: &str) -> Vec<i128> {
    let r = rx();
    let mut out = Vec::new();
    let mut prev: Option<(usize, i128)> = None;
    for m in r.ref_para.captures_iter(t) {
        let gm = m.get(0).unwrap();
        // 거대 항 번호를 건너뛰면 그 항 인용이 항 조건 없는 인용으로 접힌다 (#23).
        let n = i128::try_from(crate::py::py_int(&m[1]))
            .unwrap_or_else(|_| panic!("항 번호가 i128 범위를 넘는다: {}", &m[1]));
        assert!(n >= 1, "항 번호가 1 미만이다: {n}");
        if let Some((pe, pn)) = prev {
            if r.range_sep.is_match(&t[pe..gm.start()]) {
                assert!(n >= pn, "역방향 항 범위다: {pn}부터 {n}까지");
            }
            if r.range_sep.is_match(&t[pe..gm.start()]) && n > pn {
                assert!(
                    n - pn <= RANGE_EXPAND_MAX,
                    "범위 전개 상한({RANGE_EXPAND_MAX})을 넘는 항 범위다: {pn}부터 {n}까지"
                );
                out.extend((pn + 1)..n);
            }
        }
        out.push(n);
        prev = Some((gm.end(), n));
    }
    out
}

fn extract_item_codes(t: &str) -> Vec<i128> {
    let r = rx();
    let mut out = Vec::new();
    let mut prev: Option<(usize, i128, i128)> = None;
    for m in r.ref_item.captures_iter(t) {
        let gm = m.get(0).unwrap();
        let (main, sub, code) = art_parts(&m);
        // 호 가지 범위도 조 가지 범위와 같이 전개한다 (#23).
        if let Some((pe, _, _)) = prev {
            out.extend(range_mid_codes(prev, main, sub, &t[pe..gm.start()]));
        }
        out.push(code);
        prev = Some((gm.end(), main, sub));
    }
    out
}

fn fit_target_matches_law(kind: &str, level: i128, law_name: &str) -> bool {
    let dst_norm = strip_all_ws(law_name);
    match kind {
        "법" | "법률" => level <= 1 && rel_prefix_matches_dst("법", &dst_norm),
        "영" | "시행령" => level == 2 || rel_prefix_matches_dst("시행령", &dst_norm),
        "규칙" | "시행규칙" => {
            matches!(level, 3 | 4 | 6) || rel_prefix_matches_dst("시행규칙", &dst_norm)
        }
        "조례" => {
            (level == 5 && !dst_norm.ends_with("규칙")) || rel_prefix_matches_dst("조례", &dst_norm)
        }
        _ => false,
    }
}

fn has_matching_fit_cond(conds: &[(String, bool)], level: i128, law_name: &str) -> bool {
    let r = rx();
    conds.iter().any(|(c, ng)| {
        if *ng {
            return false;
        }
        let Some(m) = r.fit.captures(c) else {
            return false;
        };
        let target_kind = m.name("sub").or_else(|| m.name("base")).unwrap().as_str();
        fit_target_matches_law(target_kind, level, law_name)
    })
}

/// 상대 접두어(`법`/`영`/`규칙`/`조례`)가 대상 법령명(`dst_norm`, 공백 제거)과 위계상 어울리는지 확인한다 (#555).
fn rel_prefix_matches_dst(prefix: &str, dst_norm: &str) -> bool {
    match prefix {
        "법" | "법률" => {
            dst_norm.is_empty()
                || (!dst_norm.ends_with("시행령")
                    && !dst_norm.ends_with("시행규칙")
                    && !dst_norm.ends_with("조례")
                    && !dst_norm.ends_with("규칙"))
        }
        "영" | "시행령" => dst_norm.ends_with("시행령") || dst_norm.ends_with("령"),
        "규칙" | "시행규칙" => dst_norm.ends_with("시행규칙") || dst_norm.ends_with("규칙"),
        "조례" => dst_norm.ends_with("조례"),
        _ => false,
    }
}

/// 법령명 비교용 정규화: 공백 제거 + 가운뎃점(`ㆍ`/`・`) → `·` 통일 (#633).
fn norm_law_key(s: &str) -> String {
    strip_all_ws(s).replace(['ㆍ', '・'], "·")
}

#[allow(dead_code)]
pub fn ref_points_to(refs: &[String], art: i128, dst_law_name: &str, same_law: bool) -> bool {
    let r = rx();
    let dst_norm = norm_law_key(dst_law_name);
    for t in refs {
        let t = py_strip(t);
        if same_law {
            if r.other_law.is_match(t) {
                continue;
            }
        } else if let Some(lm) = r.lawname.captures(t) {
            if norm_law_key(&lm[1]) != dst_norm {
                continue;
            }
        } else if let Some(rm) = r.rel_law_je.captures(t) {
            if !rel_prefix_matches_dst(&rm[1], &dst_norm) {
                continue;
            }
        } else {
            continue;
        }
        if extract_art_codes(t).contains(&art) {
            return true;
        }
    }
    false
}

fn cited_parent_targets(refs: &[String], law_name: &str) -> Vec<(i128, Vec<i128>)> {
    let r = rx();
    let name = norm_law_key(law_name);
    let mut out = Vec::new();
    for t in refs {
        let t = py_strip(t);
        if let Some(lm) = r.lawname.captures(t) {
            if norm_law_key(&lm[1]) != name {
                continue;
            }
        } else if let Some(rm) = r.rel_law_je.captures(t) {
            if !rel_prefix_matches_dst(&rm[1], &name) {
                continue;
            }
        } else {
            continue;
        }
        let arts_m: Vec<_> = r.ref_art.captures_iter(t).collect();
        let mut prev: Option<(usize, i128, i128)> = None;
        for (idx, m) in arts_m.iter().enumerate() {
            let gm = m.get(0).unwrap();
            let (main, sub, code) = art_parts(m);
            let mut codes = Vec::new();
            if let Some((pe, _, _)) = prev {
                codes.extend(range_mid_codes(prev, main, sub, &t[pe..gm.start()]));
            }
            codes.push(code);
            let next_start = arts_m
                .get(idx + 1)
                .map_or(t.len(), |nm| nm.get(0).unwrap().start());
            let seg_after = &t[gm.end()..next_start];
            let paras = extract_para_nums(seg_after);
            for c in codes {
                out.push((c, paras.clone()));
            }
            prev = Some((gm.end(), main, sub));
        }
    }
    out
}

#[allow(dead_code)]
pub fn cited_parent_arts(refs: &[String], law_name: &str) -> HashSet<i128> {
    cited_parent_targets(refs, law_name)
        .into_iter()
        .map(|(c, _)| c)
        .collect()
}

struct Qual {
    s: String,
    ivs: Vec<(&'static str, Iv)>,
    tmpl: String,
}

pub struct Norm {
    side: String,
    overrides_truthy: bool,
    pub full: String,
    pub brief: String,
    law: String,
    law_name: String,
    level: i128,
    fam: String,
    /// fam 에서 첫 `@` 앞 base (지자체 접미 제거). 위임 해소가 국가법령→조례 쌍을
    /// 같은 fam 으로 보도록 한다 (M1, verify#3).
    fam_base: String,
    /// fam 의 `@` 뒤 기관(지자체·행정기관). 없으면 국가법령이거나 기관 미상이다 (verify#102).
    org: Option<String>,
    pub art: i128,
    para: String,
    para_num: i128,
    item: i128,
    sent: Option<i128>,
    idx: String,
    role: String,
    subj: String,
    act: String,
    obj_raw: Option<String>,
    qual: Vec<String>,
    qual_info: std::cell::OnceCell<Vec<Qual>>,
    qual_json: String,
    readings: i128,
    truncated: bool,
    /// "다음 각 호"가 각 호로 펼쳐져 만들어진 레코드인지 (생산자 `fold_items` 표지)
    folded: bool,
    anaph: bool,
    pub modal: String,
    conds: Vec<(String, bool)>,
    excs: Vec<String>,
    overrides: Vec<String>,
    #[cfg_attr(not(test), allow(dead_code))]
    refs: Vec<String>,
    art_refs: Vec<String>,
    para_refs: Vec<String>,
    deleg: Vec<String>,
    fit: bool,
    ext: bool,
    doc: String,
    expired: Option<String>,
    sig: String,
    text: String,
}

fn is_case_doc(doc: &str) -> bool {
    klaw_xml::kdocs::is_case_kind(doc)
}

fn doc_scope(a: &Norm, b: &Norm) -> Option<&'static str> {
    let (ca, cb) = (is_case_doc(&a.doc), is_case_doc(&b.doc));
    if !(ca || cb) {
        return None;
    }
    Some(if a.law == b.law {
        "같은 문서"
    } else if ca && cb {
        "문서 사이"
    } else {
        "문서와 법령"
    })
}

fn is_pos(m: &str) -> bool {
    m == "OBL" || m == "PERM"
}

/// fam 의 `@` 뒤 기관 이름. 생산자(klaw-rec)가 org 가 있는 기록에만 붙인다.
/// 생산자가 org 를 정규화하지 않으므로 앞뒤 공백만 벗겨 표기 변형(뒤 공백 등)이
/// 같은 기관을 다른 기관으로 만들지 않게 한다 (verify#104 validNB-3).
/// 내부 공백·글자 차이는 그대로 둔다: 다른 기관을 같게 보는 과잉 병합을 막기
/// 위한 최소 범위다.
pub(crate) fn org_of_fam(fam: &str) -> Option<&str> {
    fam.split_once('@')
        .map(|(_, org)| org.trim())
        .filter(|org| !org.is_empty())
}

/// 서로 다른 기관의 규정끼리인가 (M1 verify#3, verify#102). fam 격리 해제로 한
/// 그룹에 모인 쌍 중 기관(지자체·행정기관)이 다르면 서로를 구속하지 않으므로
/// 충돌 후보에서 뺀다. level 로 가르면 level 4 행정규칙이 새고 level 6
/// 국가기관 규칙이 자치법규로 오인되므로 기관 접미로 판정한다.
/// 같은 기관끼리와 국가법령(@ 없음)↔하위규정 쌍은 그대로 검사한다.
/// 기관 접미가 없는 조례 fam(validNB-4)은 level>=5 폴백으로 기존 동작을 유지한다.
fn cross_org_ordin(a: &Norm, b: &Norm) -> bool {
    match (&a.org, &b.org) {
        (Some(x), Some(y)) => x != y,
        _ => a.level >= 5 && b.level >= 5 && a.fam != b.fam,
    }
}

/// 자치단체명(행정구역명)으로 시작하는 제목인가. 생산자 klaw-rec 의
/// `starts_with_local_gov_name`(#605)과 같은 판정을 유지한다: 자치규칙의
/// 제목은 자치단체명으로 시작하므로(`성남시 공유재산 관리 규칙`,
/// `서울특별시 조례 시행규칙`) 이런 제목의 `...규칙`은 국가 법령이 아니다.
/// klaw-rec 는 이 크레이트의 dev-dependency(역방향 의존 시 Cargo 순환)이고,
/// 정방향 일반 의존으로 빼면 `build.rs` 의 로컬 `src/` 토큰 해시(`KLAW_NORM_SRC_HASH`)가
/// 외부 크레이트 본문 변경에 회전하지 않는 과소 무효화(INV-03)가 생기므로 본문을 유지하되
/// 단위 시험에서 `klaw_rec::rec::starts_with_local_gov_name` 과 전 표본 동치를 강제한다.
fn starts_with_local_gov_name(name: &str) -> bool {
    const MUNI_SUFS: &[&str] = &["특별자치시", "특별자치도", "특별시", "광역시", "자치도"];
    const AREA_SUFS: &[&str] = &[
        "특별자치시",
        "특별자치도",
        "특별시",
        "광역시",
        "자치도",
        "도",
        "시",
        "군",
        "구",
    ];
    // 대한민국 기초자치단체 가운데 2글자 행정구역명은 방위·중앙 자치구 5곳뿐이고,
    // 4글자 도·시·군·구는 아래 20곳뿐이며 나머지 단일 어근 도·시·군·구는 3글자다
    // (`해군…`·`반구…`·`교도…` 2글자 오탐 및 `도로의구조…`·`재판연구원…` 4글자 오탐 차단).
    const TWO_CHAR_GU: &[&str] = &["남구", "동구", "북구", "서구", "중구"];
    const FOUR_CHAR_AREA: &[&str] = &[
        "경상남도",
        "경상북도",
        "남양주시",
        "남제주군",
        "동대문구",
        "동두천시",
        "미추홀구",
        "부산진구",
        "북제주군",
        "서귀포시",
        "서대문구",
        "영등포구",
        "의정부시",
        "일산동구",
        "일산서구",
        "전라남도",
        "전라북도",
        "충청남도",
        "충청북도",
        "해운대구",
    ];
    // 자치단체명 뒤에 기관 표지가 이어 붙는다: `경기도교육감 소속 … 인사규칙`,
    // `서울특별시의회 회의 규칙`. 표지를 벗긴 뒤 행정구역명인지 본다 (#605).
    const ORG_SUFS: &[&str] = &["교육감", "교육청", "의회", "위원회", "사무처", "본부", "청"];
    // 행정구역 접미어로 끝나지만 행정구역명이 아닌 낱말(국가 부령 제목의 머리).
    // `도시철도운전규칙`·`철도건설규칙`·`도시철도 운전규칙` 을 자치규칙으로 오인하지 않는다.
    const NON_AREA: &[&str] = &[
        "도시", "철도", "수도", "제도", "정도", "고도", "궤도", "유도", "각도", "태도",
    ];
    let is_non_area = |s: &str| NON_AREA.iter().any(|x| s.starts_with(x));
    fn strip_org<'a>(s: &'a str) -> &'a str {
        for suf in ORG_SUFS {
            if let Some(t) = s.strip_suffix(suf) {
                if !t.is_empty() {
                    return t;
                }
            }
        }
        s
    }
    let toks: Vec<&str> = name.split_whitespace().collect();
    let is_area = |s: &str| {
        let s = strip_org(s);
        !is_non_area(s)
            && (TWO_CHAR_GU.contains(&s)
                || (s.chars().count() >= 3 && AREA_SUFS.iter().any(|x| s.ends_with(x))))
    };
    if toks.len() >= 2 {
        // 띄어 쓴 제목은 첫 낱말이 행정구역명인지만 본다.
        // (`도로의 구조·시설 기준에 관한 규칙` 같은 국가 법령 제목을 자치규칙으로 오인하지 않도록)
        return is_area(toks[0]);
    }
    // 붙여 쓴 제목은 행정구역명이 끝나는 자리에서 끊어 본다(`성남시공유재산관리규칙` → `성남시`).
    let ns = toks.join("");
    for (i, ch) in ns.char_indices() {
        let head = &ns[..i + ch.len_utf8()];
        if is_non_area(head) {
            continue;
        }
        if MUNI_SUFS.iter().any(|s| head.ends_with(s)) {
            return true;
        }
        // `도`·`시`·`군`·`구` 한 글자 접미어는 2글자 자치구 5곳, 3글자 행정구역명, 또는
        // 4글자 행정구역명 20곳일 때만 경계로 본다 (`해군…`·`반구…`·`도로의구조…규칙` 차단).
        let len = head.chars().count();
        if TWO_CHAR_GU.contains(&head)
            || FOUR_CHAR_AREA.contains(&head)
            || (len == 3 && AREA_SUFS.iter().any(|s| head.ends_with(s)))
        {
            return true;
        }
    }
    false
}

/// fam `@` 뒤 기관이 자치단체(지자체·교육감 등)인가. 자치규칙은 제목에
/// 자치단체명이 없어도(`공유재산 관리 규칙`) 기관이 지자체면 자치법규다.
/// 국가기관(`과거사정리위원회`·`행정안전부`)은 행정구역 접미어로 끝나지 않는다.
fn org_is_local_gov(org: &str) -> bool {
    const AREA_SUFS: &[&str] = &[
        "특별자치시",
        "특별자치도",
        "특별시",
        "광역시",
        "자치도",
        "도",
        "시",
        "군",
        "구",
    ];
    const ORG_SUFS: &[&str] = &["교육감", "교육청", "의회"];
    // `경상남도 고성군`처럼 광역+기초가 함께 실리면 마지막 낱말이 소속 자치단체다.
    let last = org.split_whitespace().last().unwrap_or("");
    let mut s = last;
    for suf in ORG_SUFS {
        if let Some(t) = s.strip_suffix(suf) {
            if !t.is_empty() {
                s = t;
                break;
            }
        }
    }
    s.chars().count() >= 2 && AREA_SUFS.iter().any(|x| s.ends_with(x))
}

/// 자치법규인가 (verify#102, #104 validNB-1·2). 종류(doc)가 자치법규면 그대로
/// 자치법규다. doc 가 없는 기록은 level 과 모양으로 가른다: level 5 는 조례
/// 종류에만 붙고, level 6 은 자치규칙과 국가기관 규칙이 섞이므로 자치단체명
/// 제목·지자체 기관·조례 시행규칙 모양일 때만 자치법규로 본다. 법령명에
/// `조례`가 들어간 level 4 행정규칙(`조례안 검토 지침`)은 국가기관 규정이므로
/// 자치법규가 아니다.
fn is_ordinance(n: &Norm) -> bool {
    if matches!(n.doc.as_str(), "ordin" | "ordinbyl") {
        return true;
    }
    match n.level {
        5 => true,
        6 => {
            starts_with_local_gov_name(&n.law_name)
                || n.org.as_deref().is_some_and(org_is_local_gov)
                || n.law_name
                    .split_whitespace()
                    .collect::<String>()
                    .ends_with("조례시행규칙")
        }
        _ => false,
    }
}

/// 알 수 없는 양상은 부정 쪽으로 접지 않고 드러낸다 (#758)
fn check_modal(m: &str) {
    assert!(
        matches!(m, "OBL" | "PERM" | "PROH" | "NOPOWER"),
        "알 수 없는 mod: {m:?}"
    );
}

/// expired 는 생산자(klaw-rec `expiry_of`)가 내는 `[연, 월, 일]` 배열이 기본 표기이고,
/// 문자열 `YYYY-MM-DD`·`YYYYMMDD` 도 받아 같은 날짜로 정규화한다. 실제 날짜가 아니거나
/// 다른 꼴이면(문자열 "false" 포함) 참으로 접지 않고 드러낸다 (#758).
fn check_expired(v: &Value) -> Option<String> {
    fn real_date(y: i64, m: i64, day: i64) -> String {
        let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
        let dim = [
            31,
            if leap { 29 } else { 28 },
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ];
        assert!(
            (1..=9999).contains(&y)
                && (1..=12).contains(&m)
                && day >= 1
                && day <= dim[(m - 1) as usize],
            "expired 가 실제 날짜가 아니다: [{y}, {m}, {day}]"
        );
        format!("{y:04}-{m:02}-{day:02}")
    }
    match v.get("expired") {
        None | Some(Value::Null) => None,
        Some(Value::Array(a)) => {
            let parts: Vec<i64> = a
                .iter()
                .map(|x| {
                    x.as_i64()
                        .unwrap_or_else(|| panic!("expired 배열 원소가 정수가 아니다: {x}"))
                })
                .collect();
            assert_eq!(parts.len(), 3, "expired 배열 길이가 3 이 아니다: {a:?}");
            Some(dumps(&Value::String(real_date(
                parts[0], parts[1], parts[2],
            ))))
        }
        Some(Value::String(d)) => {
            let digits: Vec<&str> = if d.is_ascii()
                && d.len() == 10
                && d.as_bytes()[4] == b'-'
                && d.as_bytes()[7] == b'-'
            {
                d.split('-').collect()
            } else if d.is_ascii() && d.len() == 8 {
                vec![&d[0..4], &d[4..6], &d[6..8]]
            } else {
                panic!("expired 가 날짜 문자열이 아니다: {d:?}");
            };
            assert!(
                digits.iter().all(|x| x.bytes().all(|b| b.is_ascii_digit())),
                "expired 가 날짜 문자열이 아니다: {d:?}"
            );
            let (y, m, day): (i64, i64, i64) = (
                digits[0].parse().unwrap(),
                digits[1].parse().unwrap(),
                digits[2].parse().unwrap(),
            );
            Some(dumps(&Value::String(real_date(y, m, day))))
        }
        Some(x) => panic!("expired 가 날짜가 아니다: {x}"),
    }
}

impl Norm {
    pub fn new(v: Value) -> Norm {
        let r = rx();
        let conds: Vec<(String, bool)> = match field(&v, "conds") {
            Value::Array(a) => a
                .iter()
                .map(|c| {
                    let c = c.as_array().expect("conds 원소가 목록이 아니다");
                    assert_eq!(c.len(), 2, "conds 원소의 길이가 2 가 아니다");
                    (
                        c[0].as_str()
                            .expect("조건 원자가 문자열이 아니다")
                            .to_string(),
                        // 부정 표시는 bool 이어야 한다. "false"·1·[] 를 참거짓으로 접으면
                        // 조건 극성이 침묵으로 뒤집힌다 (#23). mod·expired 와 같은 경계다.
                        match &c[1] {
                            Value::Bool(b) => *b,
                            x => panic!("conds 부정 표시가 참거짓이 아니다: {x}"),
                        },
                    )
                })
                .collect(),
            x => panic!("conds 가 목록이 아니다: {x}"),
        };
        let excs = str_list(&v, "excs");
        let qual = str_list(&v, "qual");
        let text = s(&v, "text").to_string();
        let modal = s(&v, "mod").to_string();
        check_modal(&modal);
        // 법령 ID 는 문자열이어야 한다. 타입 혼동이 같은 위치 비교를 우회하지 않게 한다 (#886).
        let _ = s(&v, "law");
        let law_name = s(&v, "law_name").to_string();
        let deleg: Vec<String> = match v.get("deleg") {
            None => Vec::new(),
            Some(Value::Array(a)) => a
                .iter()
                .map(|x| match x.as_str() {
                    // 위임 원자는 레코드 생성 시점에 형식·종류를 검증한다 (#23).
                    // 해소 경로에서만 보면 양상·위계가 맞지 않는 쌍에서는 검증 없이
                    // 침묵 무효가 된다. 종류 집합은 생산자(klaw-rec deleg_atoms)와
                    // deleg_level 이 공유하는 8종이다 (규칙은 생산자가 방출하지 않는다).
                    Some(s)
                        if s.strip_prefix("위임:")
                            .is_some_and(|k| deleg_level(k).is_some()) =>
                    {
                        s.to_string()
                    }
                    _ => panic!("deleg 원자가 위임:<종류> 형식이 아니다: {x}"),
                })
                .collect(),
            Some(x) => panic!("deleg 가 목록이 아니다: {x}"),
        };
        let level = i(&v, "level");
        let fit = has_matching_fit_cond(&conds, level, &law_name);
        let anaph = r.anaph.is_match(&text) && !bool_field(&v, "anaph_res");
        let brief = Obj::new()
            .raw("law", &dumps(field(&v, "law_name")))
            .s("art", &ksem_label(&v))
            .s("mod", &modal)
            .raw("role", &dumps(field(&v, "role")))
            .raw(
                "conds",
                &arr(conds
                    .iter()
                    .map(|(c, ng)| js(&format!("{}{}", if *ng { "¬" } else { "" }, c)))),
            )
            .raw("exempt", &dumps(field(&v, "excs")))
            .s("text", head_chars(&text, 240))
            .end();
        let law_json = dumps(field(&v, "law"));
        let art_n = i(&v, "art");
        let para = v.get("para").map_or(0, |p| int_of(p, "para"));
        assert!(para >= 0, "para 가 음수다: {para}");
        let para_json = dumps(field(&v, "para"));
        let item = item_of(&v);
        // 서명은 조건·예외 집합으로 만든다. 순서·중복 표기 차이로 같은 서명이 갈라지지 않게 한다 (#758).
        // "다음 각 호"·"다음 각 목" 원자는 compatible_sig 와 같이 소속 항·호까지 붙여 묶어야
        // 서로 다른 항·호의 규범이 같은 서명 버킷에 섞여 대표 쌍(a0, b0) 판정에 덮이지 않는다 (#952).
        let mut cond_set: Vec<String> = conds
            .iter()
            .map(|(c, ng)| {
                let k = atom_key_at(&law_json, art_n, &para_json, item, c);
                format!("{}{}", if *ng { "¬" } else { "" }, js(&k))
            })
            .collect();
        cond_set.sort();
        cond_set.dedup();
        let mut exc_set: Vec<String> = excs
            .iter()
            .map(|e| js(&atom_key_at(&law_json, art_n, &para_json, item, e)))
            .collect();
        exc_set.sort();
        exc_set.dedup();
        let sig = format!(
            "{}\u{0}{}\u{0}{}",
            modal,
            cond_set.join(","),
            exc_set.join(",")
        );
        let obj_raw = match v.get("obj_raw") {
            None | Some(Value::Null) => None,
            Some(Value::String(x)) if !x.is_empty() => Some(dumps(&v["obj_raw"])),
            Some(Value::String(_)) => None,
            Some(x) => panic!("obj_raw 가 문자열이 아니다: {x}"),
        };
        let qual_info = std::cell::OnceCell::new();
        // idx·sent 음수는 art·para·item 과 같은 경계로 거부한다 (#886).
        let idx_n = i(&v, "idx");
        assert!(idx_n >= 0, "idx 가 음수다: {idx_n}");
        let sent = match v.get("sent") {
            None | Some(Value::Null) => None,
            Some(p) => {
                let s = int_of(p, "sent");
                assert!(s >= 0, "sent 가 음수다: {s}");
                Some(s)
            }
        };
        Norm {
            side: format!(
                "{}, {}, {}, {}",
                law_json,
                art_n,
                dumps(field(&v, "law_name")),
                para
            ),
            overrides_truthy: get_truthy(&v, "overrides"),
            full: dumps(&v),
            brief,
            law: law_json,
            law_name,
            level,
            fam: dumps(field(&v, "fam")),
            fam_base: s(&v, "fam")
                .split_once('@')
                .map(|(base, _)| base)
                .unwrap_or(s(&v, "fam"))
                .to_string(),
            org: org_of_fam(s(&v, "fam")).map(|org| org.to_string()),
            art: art_n,
            para: para_json,
            para_num: para,
            item,
            sent,
            idx: idx_n.to_string(),
            role: s(&v, "role").to_string(),
            subj: dumps(field(&v, "subj")),
            act: dumps(field(&v, "act")),
            obj_raw,
            qual_json: dumps_get(&v, "qual", "[]"),
            qual,
            qual_info,
            readings: {
                let r = int_of(field(&v, "readings"), "readings");
                assert!(r >= 1, "readings 가 1 이상이 아니다: {r}");
                r
            },
            truncated: bool_field(&v, "truncated"),
            folded: bool_field(&v, "folded"),
            anaph,
            modal,
            conds,
            excs,
            overrides: str_list(&v, "overrides"),
            refs: str_list(&v, "refs"),
            art_refs: str_list(&v, "art_refs"),
            para_refs: str_list(&v, "para_refs"),
            deleg,
            fit,
            ext: bool_field(&v, "ext"),
            // doc·obj_raw 는 부재·null·빈 값을 모두 없음으로 통일한다 (#23).
            // 생산자는 doc 이 비면 칸 자체를 빼고 obj_raw 는 빈 문자열로 내므로
            // 세 표기가 같은 뜻이다. 그 밖의 타입은 드러낸다.
            doc: match v.get("doc") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(x)) => x.clone(),
                Some(x) => panic!("doc 가 문자열이 아니다: {x}"),
            },
            expired: check_expired(&v),
            sig,
            text,
        }
    }

    /// 한정어마다 (구간, 틀): 처음 쓸 때 계산한다
    fn quals(&self) -> &[Qual] {
        self.qual_info.get_or_init(|| {
            self.qual
                .iter()
                .map(|q| Qual {
                    s: q.clone(),
                    ivs: quantities_ex(q),
                    tmpl: qual_template(q),
                })
                .collect()
        })
    }

    /// with_deleg(n): 매칭된 위임 범위 원자를 조건에 붙인 규범 (키 순서는 그대로)
    fn with_deleg_full(&self, deleg: &str) -> String {
        let mut v: Value = serde_json::from_str(&self.full).unwrap();
        if let Some(Value::Array(a)) = v.get_mut("conds") {
            a.push(Value::Array(vec![
                Value::String(deleg.to_string()),
                Value::Bool(false),
            ]));
        }
        dumps(&v)
    }
}

fn deleg_basis(y: &Norm, x_art: i128, x_para: i128, law_name: &str) -> bool {
    let matches_x = |(a, ps): &(i128, Vec<i128>)| {
        *a == x_art && (ps.is_empty() || (x_para > 0 && ps.contains(&x_para)))
    };
    let pr = cited_parent_targets(&y.para_refs, law_name);
    if !pr.is_empty() {
        return pr.iter().any(matches_x);
    }
    let ar = cited_parent_targets(&y.art_refs, law_name);
    let distinct_arts: HashSet<i128> = ar.iter().map(|(a, _)| *a).collect();
    distinct_arts.len() == 1 && ar.iter().any(matches_x)
}

fn deleg_level(k: &str) -> Option<i128> {
    match k {
        "대통령령" => Some(2),
        "총리령" | "부령" => Some(3),
        "고시" | "훈령" | "예규" | "지침" => Some(4),
        "조례" => Some(5),
        _ => None,
    }
}

/// `s` 가 `g` 의 특칙(lex specialis)인지 확인한다.
/// `g.conds ⊆ s.conds` 이고 `g.excs ⊆ s.excs` 이며 고유 조건·예외 집합이 엄격히 크면
/// `s.applies v → g.applies v` 이고 Lean `Specialis.subsumes g s = true` 도 성립한다.
fn is_specialis(g: &Norm, s: &Norm) -> bool {
    // "다음 각 호"·"다음 각 목" 원자는 소속 항·호까지 붙여 비교한다. 다른 항의 같은
    // 문구는 다른 목록이라 포함 관계의 근거가 되지 않는다 (#952).
    let g_conds: Vec<(String, bool)> = g.conds.iter().map(|c| cond_key(g, c)).collect();
    let s_conds: Vec<(String, bool)> = s.conds.iter().map(|c| cond_key(s, c)).collect();
    if !g_conds.iter().all(|gc| s_conds.contains(gc)) {
        return false;
    }
    let g_excs: Vec<String> = g.excs.iter().map(|e| atom_key(g, e)).collect();
    let s_excs: Vec<String> = s.excs.iter().map(|e| atom_key(s, e)).collect();
    if !g_excs.iter().all(|ge| s_excs.contains(ge)) {
        return false;
    }
    s_conds.iter().any(|sc| !g_conds.contains(sc)) || s_excs.iter().any(|se| !g_excs.contains(se))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ResolvedKind {
    Proviso { spec_is_a: bool },
    Override { spec_is_a: bool },
    Fit { pos_is_a: bool },
    Deleg { pos_is_a: bool, atom: String },
    Specialis { spec_is_a: bool },
    Exception { spec_is_a: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Resolved {
    why: String,
    kind: ResolvedKind,
}

fn override_targets_other<'a>(spec: &'a Norm, target: &Norm, same_law: bool) -> Option<&'a str> {
    if spec.overrides.is_empty() {
        return None;
    }
    #[derive(Clone)]
    enum OvLawCtx<'b> {
        Bare,
        SameLaw,
        OtherStatute,
        Named(String),
        Rel(&'b str),
    }
    let r = rx();
    let spec_norm = strip_all_ws(&spec.law_name);
    let dst_norm = strip_all_ws(&target.law_name);
    for ov_raw in &spec.overrides {
        let ov = py_strip(ov_raw);
        if ov.is_empty() {
            continue;
        }
        let arts_m: Vec<_> = r.ref_art.captures_iter(ov).collect();
        if arts_m.is_empty() {
            continue;
        }
        let mut cur_ctx = OvLawCtx::Bare;
        let mut prev_art: Option<(usize, i128, i128)> = None;
        for (idx, m) in arts_m.iter().enumerate() {
            let gm = m.get(0).unwrap();
            let seg_start = if idx == 0 {
                0
            } else {
                arts_m[idx - 1].get(0).unwrap().end()
            };
            let seg_before = &ov[seg_start..gm.start()];
            if let Some(lm) = r.any_lawname.captures_iter(seg_before).last() {
                let b_end = lm.get(0).unwrap().end();
                let after = strip_all_ws(&seg_before[b_end..]);
                let mut name = strip_all_ws(&lm[1]);
                if after == "시행령" || after == "시행규칙" {
                    name.push_str(&after);
                }
                cur_ctx = OvLawCtx::Named(name);
                prev_art = None;
            } else if r.other_statute.is_match(seg_before) {
                cur_ctx = OvLawCtx::OtherStatute;
                prev_art = None;
            } else if let Some(rm) = r.ov_rel_tail.captures(seg_before) {
                let ms = rm.get(0).unwrap().start();
                let prev_hangul = seg_before[..ms]
                    .chars()
                    .next_back()
                    .is_some_and(|c| ('가'..='힣').contains(&c));
                if !prev_hangul {
                    let rk = rm.name("rk").unwrap().as_str();
                    if rm.name("deix").map(|g| g.as_str()) == Some("이")
                        && fit_target_matches_law(rk, spec.level, &spec.law_name)
                    {
                        cur_ctx = OvLawCtx::SameLaw;
                    } else {
                        cur_ctx = OvLawCtx::Rel(rk);
                    }
                    prev_art = None;
                }
            }
            let (main, sub, code) = art_parts(m);
            let mut codes = Vec::new();
            if let Some((pe, _, _)) = prev_art {
                codes.extend(range_mid_codes(prev_art, main, sub, &ov[pe..gm.start()]));
            }
            codes.push(code);
            prev_art = Some((gm.end(), main, sub));
            let ctx_ok = if same_law {
                match &cur_ctx {
                    OvLawCtx::Bare | OvLawCtx::SameLaw => true,
                    OvLawCtx::Named(n) => !spec_norm.is_empty() && n == &spec_norm,
                    _ => false,
                }
            } else {
                match &cur_ctx {
                    OvLawCtx::Named(n) => !dst_norm.is_empty() && n == &dst_norm,
                    OvLawCtx::Rel(rk) => rel_prefix_matches_dst(rk, &dst_norm),
                    _ => false,
                }
            };
            if ctx_ok && codes.contains(&target.art) {
                let next_start = arts_m
                    .get(idx + 1)
                    .map_or(ov.len(), |nm| nm.get(0).unwrap().start());
                let tail = &ov[gm.end()..next_start];
                let stop = tail.find('「').unwrap_or(tail.len());
                let paras = extract_para_nums(&tail[..stop]);
                if paras.is_empty() || (target.para_num > 0 && paras.contains(&target.para_num)) {
                    return Some(ov_raw.as_str());
                }
            }
        }
    }
    None
}

/// 같은 조 안의 '불구하고'·'제외하고' 특칙이 실제 상대 규범(`target`)을 가리키는지 확인한다 (#558, #604).
fn same_art_override_targets(spec: &Norm, target: &Norm) -> bool {
    if spec.overrides.is_empty() {
        return false;
    }
    let r = rx();
    let spec_norm = strip_all_ws(&spec.law_name);
    for ov in &spec.overrides {
        let ov = py_strip(ov);
        if ov.is_empty() {
            continue;
        }
        let mut foreign = false;
        for lm in r.any_lawname.captures_iter(ov) {
            if !spec_norm.is_empty() && strip_all_ws(&lm[1]) != spec_norm {
                foreign = true;
                break;
            }
        }
        if foreign || r.other_statute.is_match(ov) {
            continue;
        }
        if let Some(rm) = r.rel_law_je.captures(ov) {
            if !rel_prefix_matches_dst(&rm[1], &spec_norm) {
                continue;
            }
        }
        let arts = extract_art_codes(ov);
        if !arts.is_empty() && !arts.contains(&target.art) {
            continue;
        }
        let items = extract_item_codes(ov);
        let paras = extract_para_nums(ov);
        if !paras.is_empty() {
            if paras.contains(&target.para_num)
                && (items.is_empty() || target.item == 0 || items.contains(&target.item))
            {
                return true;
            }
            continue;
        }
        if ov.contains("전항") {
            if spec.para_num > 1 && target.para_num == spec.para_num - 1 {
                return true;
            }
            continue;
        }
        if !items.is_empty() {
            if spec.para_num == target.para_num
                && (target.item == 0 || items.contains(&target.item))
            {
                return true;
            }
            continue;
        }
        if !arts.is_empty() || r.same_art_word.is_match(ov) {
            return true;
        }
    }
    false
}

/// 예외 관계 그래프의 간선 판정 (#933).
/// `spec` 이 `general` 의 예외(`exception_of`)인지 좁은 조건으로만 인정한다:
/// 같은 법령, 반대 양상, 예외 쪽이 조건부(조건·예외 원자 또는 단서 역할)이고
/// 예외 표지 문구를 가지며, 위치가 본칙 바로 뒤 인접 항이거나 인접 조다.
/// 진짜 충돌을 숨기지 않기 위해 무조건 반대 양상이나 떨어진 조문은 간선으로 만들지 않는다.
fn exception_of(general: &Norm, spec: &Norm) -> bool {
    if general.law != spec.law || general.art <= 0 || is_pos(&general.modal) == is_pos(&spec.modal)
    {
        return false;
    }
    let conditional = !spec.conds.is_empty() || !spec.excs.is_empty() || spec.role == "proviso";
    if !conditional {
        return false;
    }
    // 명시 특칙 문구가 있으면 그 문구가 가리키는 조문이 예외의 상대다.
    // 다른 조문을 가리키는 특칙을 인접하다는 이유만으로 이 본칙의 예외로 가로채지 않는다.
    if !spec.overrides.is_empty()
        && override_targets_other(spec, general, true).is_none()
        && !(general.art == spec.art && same_art_override_targets(spec, general))
    {
        return false;
    }
    // 부정 표현("예외 없이"·"예외가 없이" 등 공백 변형 포함)은 반대 뜻이다.
    // 강한·약한 표지 판정 전에 지우고, 부정 표현이 있으면 약한 표지("경우에는"·"때에는")도
    // 인정하지 않는다. 약한 표지만 원문을 보면 본칙이 무조건일 때
    // "예외 없이 … 경우에는"이 예외 간선으로 되살아난다.
    let text_ws = strip_all_ws(&spec.text);
    let has_neg = text_ws.contains("예외없이")
        || text_ws.contains("예외가없이")
        || text_ws.contains("예외는없이");
    let text_no_neg = text_ws
        .replace("예외가없이", "")
        .replace("예외는없이", "")
        .replace("예외없이", "");
    // 강한 표지는 그 자체로 예외 구조를 가리킨다.
    let strong = ["다음각호", "다만", "예외", "제외하고", "불구하고"]
        .iter()
        .any(|m| text_no_neg.contains(m));
    // 약한 표지("경우에는"·"때에는")는 조건부 규범 대부분에 있어, 본칙도 조건부이면
    // 독립 제한·실제 충돌과 구별되지 않는다. 본칙이 무조건이거나 예외 원자·단서 역할이
    // 따로 있을 때만 인정한다.
    let weak = !has_neg && (text_no_neg.contains("경우에는") || text_no_neg.contains("때에는"));
    let weak_ok = weak
        && ((general.conds.is_empty() && general.excs.is_empty())
            || !spec.excs.is_empty()
            || spec.role == "proviso");
    if !strong && !weak_ok {
        return false;
    }
    if general.art == spec.art {
        // 같은 조: 예외는 본칙 바로 다음 항
        return general.para_num > 0 && general.para_num.checked_add(1) == Some(spec.para_num);
    }
    // 인접 조: 뒤 조의 첫 항(또는 항 없음)만 본칙 바로 뒤로 본다.
    if spec.para_num > 1 {
        return false;
    }
    // 제N조 -> 제N+1조 (코드 +1000) 또는 제N조의M -> 제N조의M+1 (코드 +1).
    // 가지번호 있는 조(제N조의M)에 +1000 을 적용하면 제N+1조의M 이 되어 인접 조가 아니다.
    if general.art % 1000 == 0 {
        general.art.checked_add(1000) == Some(spec.art)
    } else {
        general.art.checked_add(1) == Some(spec.art) && spec.art % 1000 != 0
    }
}

/// 그룹 안 규범들 사이의 예외 관계 그래프를 만든다 (#933).
/// 간선은 (예외 규범 인덱스, 본칙 규범 인덱스) 쌍으로 기록한다.
/// 해소 판정은 쌍마다 exception_of 를 직접 부르므로 이 함수는 시험에서만 쓴다.
#[cfg(test)]
fn exception_graph(ns: &[Norm]) -> HashSet<(usize, usize)> {
    let mut edges = HashSet::new();
    for (si, spec) in ns.iter().enumerate() {
        for (gi, general) in ns.iter().enumerate() {
            if si != gi && exception_of(general, spec) {
                edges.insert((si, gi));
            }
        }
    }
    edges
}

fn resolved_detail(a: &Norm, b: &Norm) -> Option<Resolved> {
    let adj = |main: &Norm, prov: &Norm| match (main.sent, prov.sent) {
        (Some(ms), Some(ps)) => ps == ms || ps == ms + 1,
        _ => true,
    };
    if a.law == b.law && a.art == b.art && a.para == b.para && a.item == b.item {
        if a.role == "main" && b.role == "proviso" && adj(a, b) {
            return Some(Resolved {
                why: PROVISO_WHY.into(),
                kind: ResolvedKind::Proviso { spec_is_a: false },
            });
        }
        if a.role == "proviso" && b.role == "main" && adj(b, a) {
            return Some(Resolved {
                why: PROVISO_WHY.into(),
                kind: ResolvedKind::Proviso { spec_is_a: true },
            });
        }
    }
    // 단서가 "다음 각 호"로 펼쳐지면 단서 규범은 그 항의 호에 놓인다. 본문(호 0)과 같은 항의
    // 단서 호는 같은 단서 관계다 (#952). 다만 호에 놓인 단서가 모두 펼쳐진 단서는 아니다:
    // 호 자체의 내부 단서나 비인접 문장의 단서까지 항 본문에 양보하면 #558 회귀다.
    // 펼쳐진 레코드 표지(`folded`)가 있고 본문 문장과 인접할 때만 해소한다. 문장 번호를
    // 모르면 인접을 확인할 수 없으므로 이 분기에서는 해소하지 않는다.
    if a.law == b.law && a.art == b.art && a.para == b.para && a.item != b.item {
        let adj_known = |main: &Norm, prov: &Norm| match (main.sent, prov.sent) {
            (Some(ms), Some(ps)) => ps == ms || ps == ms + 1,
            _ => false,
        };
        if a.role == "main"
            && a.item == 0
            && b.role == "proviso"
            && b.item > 0
            && b.folded
            && adj_known(a, b)
        {
            return Some(Resolved {
                why: PROVISO_WHY.into(),
                kind: ResolvedKind::Proviso { spec_is_a: false },
            });
        }
        if b.role == "main"
            && b.item == 0
            && a.role == "proviso"
            && a.item > 0
            && a.folded
            && adj_known(b, a)
        {
            return Some(Resolved {
                why: PROVISO_WHY.into(),
                kind: ResolvedKind::Proviso { spec_is_a: true },
            });
        }
    }
    // 특칙('불구하고'·'제외하고'): 특칙 문구 자체가 가리키는 상대 조문 대조 (#533, #584)
    let a_ov_same = if a.law == b.law && a.art != b.art {
        override_targets_other(a, b, true)
    } else {
        None
    };
    let b_ov_same = if b.law == a.law && a.art != b.art {
        override_targets_other(b, a, true)
    } else {
        None
    };
    if a_ov_same.is_some() ^ b_ov_same.is_some() {
        let spec_is_a = a_ov_same.is_some();
        let ov = a_ov_same.or(b_ov_same).unwrap();
        return Some(Resolved {
            why: format!("'{ov}' (특칙이 상대 조문을 가리킴)"),
            kind: ResolvedKind::Override { spec_is_a },
        });
    }
    let a_ov_cross = if a.law != b.law && a.level <= b.level {
        override_targets_other(a, b, false)
    } else {
        None
    };
    let b_ov_cross = if b.law != a.law && b.level <= a.level {
        override_targets_other(b, a, false)
    } else {
        None
    };
    if a_ov_cross.is_some() ^ b_ov_cross.is_some() {
        let spec_is_a = a_ov_cross.is_some();
        let ov = a_ov_cross.or(b_ov_cross).unwrap();
        return Some(Resolved {
            why: format!("'{ov}' (특칙이 상대 법령 조문을 가리킴)"),
            kind: ResolvedKind::Override { spec_is_a },
        });
    }
    if !(a_ov_same.is_some() && b_ov_same.is_some())
        && !(a_ov_cross.is_some() && b_ov_cross.is_some())
        && a.law == b.law
        && a.art == b.art
    {
        let a_ov_here = same_art_override_targets(a, b);
        let b_ov_here = same_art_override_targets(b, a);
        if a_ov_here ^ b_ov_here {
            return Some(Resolved {
                why: "같은 조 안의 '불구하고'·'제외하고' 특칙".into(),
                kind: ResolvedKind::Override {
                    spec_is_a: a_ov_here,
                },
            });
        }
    }
    for (pos_is_a, x, y) in [(true, a, b), (false, b, a)] {
        if is_pos(&x.modal) && !is_pos(&y.modal) && x.law == y.law && x.fit {
            return Some(Resolved {
                why: FIT_WHY.into(),
                kind: ResolvedKind::Fit { pos_is_a },
            });
        }
    }
    // 복수 위임(deleg) 전수 순회 (#533)
    for (pos_is_a, x, y) in [(true, a, b), (false, b, a)] {
        if is_pos(&x.modal) && !is_pos(&y.modal) && x.fam_base == y.fam_base && x.level < y.level {
            for d in &x.deleg {
                let k = d
                    .split_once(':')
                    .map(|p| p.1)
                    .unwrap_or_else(|| panic!("위임 원자에 ':' 가 없다: {d}"));
                if deleg_level(k) == Some(y.level) && deleg_basis(y, x.art, x.para_num, &x.law_name)
                {
                    return Some(Resolved {
                        why: DELEG_WHY.into(),
                        kind: ResolvedKind::Deleg {
                            pos_is_a,
                            atom: d.clone(),
                        },
                    });
                }
            }
        }
    }
    if a.level == b.level {
        if is_specialis(a, b) {
            return Some(Resolved {
                why: SPECIALIS_WHY.into(),
                kind: ResolvedKind::Specialis { spec_is_a: false },
            });
        }
        if is_specialis(b, a) {
            return Some(Resolved {
                why: SPECIALIS_WHY.into(),
                kind: ResolvedKind::Specialis { spec_is_a: true },
            });
        }
    }
    // 예외 관계 그래프 (#933): 인접 항·인접 조 조건부 반대 양상은 본칙의 예외로 해소한다.
    // 명시 특칙·적합 조건·위임·묵시적 특별규정이 먼저다. 이들은 근거가 더 분명하거나 커널이
    // 확인하는 관계이고, 예외를 앞에 두면 인접 조라는 이유만으로 명시 특칙의 우선 방향을 뒤집는다.
    // 양방향 모두 성립하면 임의로 한쪽을 예외로 고르지 않는다.
    let a_exc = exception_of(b, a);
    let b_exc = exception_of(a, b);
    if a_exc ^ b_exc {
        return Some(Resolved {
            why: EXCEPTION_WHY.into(),
            kind: ResolvedKind::Exception { spec_is_a: a_exc },
        });
    }
    None
}

#[allow(dead_code)]
pub fn resolved(a: &Norm, b: &Norm) -> Option<String> {
    resolved_detail(a, b).map(|r| r.why)
}

struct Witness {
    kind: &'static str,
    t: BigInt,
    pos: String,
    neg: String,
    wa: Win,
    wb: Win,
}

fn win_json(w: &Win) -> String {
    format!(
        "[{}, {}]",
        w.0,
        w.1.as_ref().map_or("null".to_string(), |h| h.to_string())
    )
}

fn keys_eq(a: &[(&'static str, Iv)], b: &[(&'static str, Iv)]) -> bool {
    a.len() == b.len() && a.iter().all(|(k, _)| b.iter().any(|(k2, _)| k2 == k))
}

fn covers_detail(a: &Norm, b: &Norm, amb: &mut u64) -> (bool, Option<Witness>) {
    let mut pos: Vec<&Qual> = Vec::new();
    for q in a.quals() {
        if !pos.iter().any(|p| p.s == q.s) {
            pos.push(q);
        }
    }
    let mut witness: Option<Witness> = None;
    let mut covered = true;
    for x in b.quals() {
        if pos.iter().any(|p| p.s == x.s) {
            continue;
        }
        let mut hit = false;
        if !x.ivs.is_empty() {
            let ys: Vec<&Qual> = pos
                .iter()
                .copied()
                .filter(|y| !y.ivs.is_empty() && y.tmpl == x.tmpl && keys_eq(&y.ivs, &x.ivs))
                .collect();
            if ys.len() > 1 {
                *amb += 1;
            }
            if !ys.is_empty() {
                let mut subset_all = true;
                let mut bad = Vec::new();
                for (k, iv_b) in &x.ivs {
                    // 같은 구간 키가 여럿이면 첫 번째만 보지 않고 전부 교집합한다 (#758)
                    let mut it = ys
                        .iter()
                        .flat_map(|y| y.ivs.iter().filter(|(k2, _)| k2 == k).map(|(_, iv)| iv));
                    let first = it.next().unwrap().clone();
                    let iv_a = it.fold(first, |acc, cur| iv_intersect(&acc, cur));
                    if !iv_sub(&iv_a, iv_b) {
                        subset_all = false;
                        if let Some((t, wa, wb)) = iv_witness_nat(&iv_a, iv_b) {
                            bad.push((*k, t, wa, wb));
                        }
                    }
                }
                if subset_all {
                    hit = true;
                } else if witness.is_none() && !bad.is_empty() {
                    let (k, t, wa, wb) = bad.swap_remove(0);
                    let pos_label = if ys.len() == 1 {
                        ys[0].s.clone()
                    } else {
                        let mut ss: Vec<&str> = ys.iter().map(|y| y.s.as_str()).collect();
                        ss.sort();
                        ss.join(", ")
                    };
                    witness = Some(Witness {
                        kind: k,
                        t,
                        pos: pos_label,
                        neg: x.s.clone(),
                        wa,
                        wb,
                    });
                }
            }
        }
        if !hit {
            covered = false;
        }
    }
    (covered, if covered { None } else { witness })
}

/// 원자를 비교용으로 정규화한다. "다음 각 호"는 그 항의 각 호 목록을, "다음 각 목"은
/// 그 호의 각 목 목록을 가리키므로 소속 법령·조·항(목은 호까지)을 붙여, 다른 항·호의
/// 같은 문구와 같은 원자로 보지 않는다 (#952).
fn atom_key_at(law: &str, art: i128, para: &str, item: i128, atom: &str) -> String {
    let t = strip_all_ws(atom);
    if t.contains("다음각목") {
        format!("{atom}\0{law}\0{art}\0{para}\0{item}")
    } else if t.contains("다음각호") {
        format!("{atom}\0{law}\0{art}\0{para}")
    } else {
        atom.to_string()
    }
}

fn atom_key(n: &Norm, atom: &str) -> String {
    atom_key_at(&n.law, n.art, &n.para, n.item, atom)
}

fn cond_key(n: &Norm, c: &(String, bool)) -> (String, bool) {
    (atom_key(n, &c.0), c.1)
}

/// 두 규범의 조건 집합이 모두 비어 있지 않고 어느 쪽도 다른 쪽을 포함하지 않으면 참.
/// 이때 충돌의 증인은 해석하지 않은 서로 다른 조건 원자가 동시에 성립하는 상황뿐이라,
/// 원자를 해석하지 않는 한 그 상황이 실제로 있는지 알 수 없다. 충돌로 보고하지 않는다 (#952).
fn independent_conds(a: &Norm, b: &Norm) -> bool {
    if a.conds.is_empty() || b.conds.is_empty() {
        return false;
    }
    let ka: HashSet<(String, bool)> = a.conds.iter().map(|c| cond_key(a, c)).collect();
    let kb: HashSet<(String, bool)> = b.conds.iter().map(|c| cond_key(b, c)).collect();
    !(ka.is_subset(&kb) || kb.is_subset(&ka))
}

/// 예외 원자가 "법령·법률·지침·규정에 따른 경우"라는 일반 유보뿐인지 본다 (#952).
/// 조·항 번호나 구체 요건이 들어 있으면 일반 유보가 아니다.
fn general_reservation(exc: &str) -> bool {
    let t = strip_all_ws(exc);
    if t.is_empty()
        || t.chars().count() > 24
        || t.chars().any(|c| c.is_ascii_digit())
        || (t.contains('제') && t.contains('조'))
    {
        return false;
    }
    let core: String = t.chars().filter(|c| ('가'..='힣').contains(c)).collect();
    let mut rest = core.clone();
    for w in [
        "관계법령",
        "다른법령",
        "다른법률",
        "법령",
        "법률",
        "지침",
        "규정",
        "이법",
        "이영",
        "이규칙",
    ] {
        rest = rest.replace(w, "");
    }
    rest.len() < core.len()
        && rest
            .chars()
            .all(|c| "및또는등에의따른하는한경우".contains(c))
}

/// 일반 유보 예외 하나가 상대 규범을 가리킬 수 있는지 본다. "다른 법령·관계 법령"은
/// 다른 법령의 규정을, "다른 법률"은 다른 법률(위계 1 이하)의 규정을 가리키고, 그 밖의
/// "법령·지침에 따른 경우"는 같은 법령의 규정을 가리킨다.
/// 자치법규(조례·자치규칙)의 "법령에 따른 경우" 유보는 자기 문서가 아니라 상위 국가법령
/// (법률·대통령령·총리령·부령, level<=3)의 규정을 가리킨다 (M1 verify#3: fam 격리 해제로
/// 국가법령↔조례 쌍이 검사 대상에 들어오면서 법률유보 예외가 충돌로 새는 것을 막는다).
/// 같은 자리의 "법률에 따른 경우"는 법령 가운데 법률(level<=1)만 가리킨다 — `다른 법률`
/// 분기와 같은 위계 상한이다 (verify#182 NB-1).
fn reservation_covers(pos: &Norm, neg: &Norm, exc: &str) -> bool {
    let t = strip_all_ws(exc);
    let other_statute = t.contains("다른법률");
    let other_law = t.contains("다른법령") || t.contains("관계법령");
    let rest = t
        .replace("다른법률", "")
        .replace("다른법령", "")
        .replace("관계법령", "");
    let same_law_word = ["법령", "법률", "지침", "규정", "이법", "이영", "이규칙"]
        .iter()
        .any(|w| rest.contains(w));
    // 조례가 "법령에 따른 경우"라고 유보하면 그 법령은 상위 국가법령(level<=3)이다.
    // "법률에 따른 경우"는 그중 법률(level<=1)만 가리킨다 — 시행령·시행규칙은 법률이
    // 아니므로 `다른법률` 분기와 같은 위계 상한(level<=1)을 쓴다 (verify#182 NB-1).
    // 행정규칙(level 4)·다른 조례는 법령이 아니므로 이 유보에 들지 않는다.
    let bare_statute = rest.contains("법령");
    let bare_act = rest.contains("법률");
    let pos_is_higher_statute = !is_ordinance(pos) && pos.level <= 3 && pos.level < neg.level;
    let pos_is_higher_act = !is_ordinance(pos) && pos.level <= 1 && pos.level < neg.level;
    (same_law_word && pos.law == neg.law)
        || (bare_statute && is_ordinance(neg) && pos_is_higher_statute)
        || (bare_act && is_ordinance(neg) && pos_is_higher_act)
        || (other_law && pos.law != neg.law)
        || (other_statute && pos.law != neg.law && pos.level <= 1)
}

/// 부정(금지·무권한) 쪽의 예외가 모두 일반 유보이고, 그중 하나라도 상대 규범을
/// 가리킬 수 있으면 참 (#952).
/// 양상을 함께 검사한다: 허용·의무 쪽에만 일반 유보 예외가 있는 쌍은 보류하지 않는다.
fn reserved_by_law(pos: &Norm, neg: &Norm) -> bool {
    is_pos(&pos.modal)
        && !is_pos(&neg.modal)
        && !neg.excs.is_empty()
        && neg.excs.iter().all(|e| general_reservation(e))
        && neg.excs.iter().any(|e| reservation_covers(pos, neg, e))
}

fn compatible_sig(a: &Norm, b: &Norm) -> bool {
    // "다음 각 호"·"다음 각 목" 원자는 소속 항·호까지 붙여 비교한다. 다른 항의 목록을
    // 가리키는 같은 문구가 조건과 예외에 각각 있어도 배타로 보지 않는다 (#952).
    let mut pos: HashSet<String> = HashSet::new();
    let mut neg: HashSet<String> = HashSet::new();
    for n in [a, b] {
        for c in &n.conds {
            if c.1 {
                neg.insert(atom_key(n, &c.0));
            } else {
                pos.insert(atom_key(n, &c.0));
            }
        }
        neg.extend(n.excs.iter().map(|x| atom_key(n, x)));
    }
    pos.is_disjoint(&neg)
}

pub fn size_bucket(n: usize) -> u64 {
    let mut b = 1u64;
    while b * 10 <= n as u64 {
        b *= 10;
    }
    b
}

#[derive(Default)]
pub struct Stats {
    pub group_size: Vec<(u64, u64)>,
    pub sig_pairs: u64,
    pub capped_pairs: u64,
    pub amb: u64,
    pub conflicts: u64,
    pub resolved: u64,
    pub abstained: u64,
    pub certs: u64,
    pub max_group: usize,
}

impl Stats {
    pub fn bump_size(&mut self, b: u64, by: u64) {
        match self.group_size.iter_mut().find(|e| e.0 == b) {
            Some(e) => e.1 += by,
            None => self.group_size.push((b, by)),
        }
    }
}

pub struct NormOut<W: Write> {
    pub conf_strip: W,
    pub conf_full: Option<W>,
    pub side: W,
    pub res_strip: W,
    pub res_full: Option<W>,
    pub certs: Option<W>,
    /// 판단 보류 (#952): 충돌도 해소도 아닌 쌍
    pub abstain: W,
}

/// 해소 쌍 하나: 줄인 판(dump 가 *_full 을 뺀 것)과 전체 판을 함께 쓴다
struct Dual {
    strip: Obj,
    full: Obj,
}
impl Dual {
    fn new() -> Self {
        Dual {
            strip: Obj::new(),
            full: Obj::new(),
        }
    }
    fn both(self, k: &str, v: &str) -> Self {
        Dual {
            strip: self.strip.raw(k, v),
            full: self.full.raw(k, v),
        }
    }
    fn full_only(self, k: &str, v: &str) -> Self {
        Dual {
            strip: self.strip,
            full: self.full.raw(k, v),
        }
    }
}

fn set2(a: &str, b: &str, x: &str, y: &str) -> bool {
    (a == x && b == y) || (a == y && b == x)
}

fn side_json(n: &Norm) -> &str {
    &n.side
}

impl<W: Write> NormOut<W> {
    fn res(&mut self, d: Dual, st: &mut Stats) {
        st.resolved += 1;
        writeln!(self.res_strip, "{}", d.strip.end()).unwrap();
        if let Some(f) = self.res_full.as_mut() {
            writeln!(f, "{}", d.full.end()).unwrap();
        }
    }
}

pub fn check_norm_shard<W: Write>(path: &str, st: &mut Stats, out: &mut NormOut<W>) {
    let t0 = std::time::Instant::now();
    let g = Grouped::open(path, Kind::Norm);
    let t1 = t0.elapsed();
    let mut tread = std::time::Duration::ZERO;
    let mut tnew = std::time::Duration::ZERO;
    for gi in 0..g.groups.len() {
        let len = g.groups[gi].len();
        st.max_group = st.max_group.max(len);
        st.bump_size(size_bucket(len), 1);
        let tr = std::time::Instant::now();
        let raws = g.read_raw(gi);
        tread += tr.elapsed();
        let tn = std::time::Instant::now();
        // 그룹이 1건이거나 한쪽 양상만 있어도 나머지 필드를 검증한다. 깨진 레코드가 침묵 통과하지 않게 한다 (#758).
        let ns: Vec<Norm> = raws
            .iter()
            .map(|r| Norm::new(serde_json::from_slice(r).expect("샤드 줄")))
            .collect();
        tnew += tn.elapsed();
        let np = ns.iter().filter(|n| is_pos(&n.modal)).count();
        if np == 0 || np == ns.len() {
            continue; // 파이썬: if not pos or not neg
        }
        check_group(&ns, st, out);
    }
    if env_flag("KLAW_NORM_TIME", false) {
        eprintln!(
            "{path}: key {:?} read {:?} new {:?} total {:?}",
            t1,
            tread,
            tnew,
            t0.elapsed()
        );
    }
}

fn check_group<W: Write>(ns: &[Norm], st: &mut Stats, out: &mut NormOut<W>) {
    // 서명별 묶음 (처음 나온 순서)
    let mut pos: Vec<Vec<usize>> = Vec::new();
    let mut neg: Vec<Vec<usize>> = Vec::new();
    let mut pidx: HashMap<&str, usize> = HashMap::new();
    let mut nidx: HashMap<&str, usize> = HashMap::new();
    for (k, n) in ns.iter().enumerate() {
        let (list, idx) = if is_pos(&n.modal) {
            (&mut pos, &mut pidx)
        } else {
            (&mut neg, &mut nidx)
        };
        let j = *idx.entry(n.sig.as_str()).or_insert_with(|| {
            list.push(Vec::new());
            list.len() - 1
        });
        list[j].push(k);
    }
    if pos.is_empty() || neg.is_empty() {
        return;
    }
    for aa in &pos {
        for bb in &neg {
            if aa.iter().chain(bb.iter()).all(|&k| ns[k].ext) {
                continue;
            }
            // 지자체가 다른 조례끼리는 서명 버킷 대표·조기 해소 분기에서도 견주지 않는다 (M1, validNB-2).
            // 외부 맥락(ext) 쌍도 아래 후보 루프와 같이 대표 선택에서 빼 배타 해소·인증서가 새지 않게 한다.
            // 국가법령·같은 지자체 쌍이 하나라도 있으면 그 쌍을 대표로 고른다.
            let mut pairs = 0u64;
            let mut rep: Option<(usize, usize, (bool, bool))> = None;
            for &ai in aa {
                for &bi in bb {
                    let (a, b) = (&ns[ai], &ns[bi]);
                    if cross_org_ordin(a, b) || (a.ext && b.ext) {
                        continue;
                    }
                    pairs += 1;
                    let rank = (a.ext, b.ext);
                    if rep.is_none_or(|(_, _, best)| rank < best) {
                        rep = Some((ai, bi, rank));
                    }
                }
            }
            let Some((ai0, bi0, _)) = rep else {
                continue; // 모든 쌍이 서로 다른 지자체의 조례 또는 외부 맥락(ext) 쌍
            };
            st.sig_pairs += 1;
            let a0 = &ns[ai0];
            let b0 = &ns[bi0];
            if !compatible_sig(a0, b0) {
                let d = Dual::new()
                    .both("a", &a0.brief)
                    .both("b", &b0.brief)
                    .both("why", &js("조건이 서로 배타"))
                    .both("pairs", &pairs.to_string());
                out.res(d, st);
                if let Some(c) = out.certs.as_mut() {
                    st.certs += 1;
                    writeln!(c, "[{}, {}]", a0.full, b0.full).unwrap();
                }
                continue;
            }
            // 상한은 등급을 계산한 뒤 B 등급 우선으로 적용한다 (#758)
            let mut candidates: Vec<(bool, usize, usize)> = Vec::new();
            for &ai in aa {
                for &bi in bb {
                    let (a, b) = (&ns[ai], &ns[bi]);
                    if a.law == b.law && a.idx == b.idx {
                        continue;
                    }
                    if cross_org_ordin(a, b) {
                        continue;
                    }
                    if a.ext && b.ext {
                        continue;
                    }
                    if let Some(res) = resolved_detail(a, b) {
                        let mut d = Dual::new()
                            .both("a", &a.brief)
                            .both("b", &b.brief)
                            .both("why", &js(&res.why));
                        match res.kind {
                            ResolvedKind::Fit { pos_is_a } => {
                                let (p, q) = if pos_is_a { (a, b) } else { (b, a) };
                                d = d
                                    .full_only("a_full", &p.full)
                                    .full_only("b_full", &q.full)
                                    .both("act", &a.act);
                            }
                            ResolvedKind::Deleg { pos_is_a, atom } => {
                                let (p, q) = if pos_is_a { (a, b) } else { (b, a) };
                                let pf = p.with_deleg_full(&atom);
                                d = d
                                    .full_only("a_full", &pf)
                                    .full_only("b_full", &q.full)
                                    .both("act", &a.act);
                            }
                            ResolvedKind::Proviso { spec_is_a }
                            | ResolvedKind::Override { spec_is_a }
                            | ResolvedKind::Exception { spec_is_a } => {
                                let (g, sp) = if spec_is_a { (b, a) } else { (a, b) };
                                d = d
                                    .full_only("g_full", &g.full)
                                    .full_only("s_full", &sp.full)
                                    .both("act", &a.act)
                                    .both("marker", "true");
                            }
                            ResolvedKind::Specialis { spec_is_a } => {
                                let (g, sp) = if spec_is_a { (b, a) } else { (a, b) };
                                d = d
                                    .full_only("g_full", &g.full)
                                    .full_only("s_full", &sp.full)
                                    .both("act", &a.act);
                            }
                        }
                        out.res(d, st);
                        continue;
                    }
                    let (cov, wit) = covers_detail(a, b, &mut st.amb);
                    if !cov {
                        let only_numeric = wit.as_ref().is_some_and(|w| {
                            b.qual.iter().all(|x| a.qual.contains(x) || *x == w.neg)
                        });
                        let mut d = Dual::new()
                            .both("a", &a.brief)
                            .both("b", &b.brief)
                            .both(
                                "why",
                                &js(if only_numeric {
                                    RESTRICT_WIN_WHY
                                } else {
                                    RESTRICT_WHY
                                }),
                            )
                            .both("qa", &a.qual_json)
                            .both("qb", &b.qual_json);
                        if only_numeric {
                            let w = wit.unwrap();
                            let wj = Obj::new()
                                .s("kind", w.kind)
                                .n("t", &w.t)
                                .s("pos", &w.pos)
                                .s("neg", &w.neg)
                                .raw("wa", &win_json(&w.wa))
                                .raw("wb", &win_json(&w.wb))
                                .end();
                            d = d.both("win", &wj);
                        }
                        out.res(d, st);
                        continue;
                    }
                    if a.expired.is_some() || b.expired.is_some() {
                        let d = Dual::new()
                            .both("a", &a.brief)
                            .both("b", &b.brief)
                            .both("why", &js(EXPIRED_WHY))
                            .both("a_expires", a.expired.as_deref().unwrap_or("null"))
                            .both("b_expires", b.expired.as_deref().unwrap_or("null"));
                        out.res(d, st);
                        continue;
                    }
                    let abstain = if independent_conds(a, b) {
                        Some(ABSTAIN_COND_WHY)
                    } else if reserved_by_law(a, b) || reserved_by_law(b, a) {
                        Some(ABSTAIN_RESERVE_WHY)
                    } else {
                        None
                    };
                    if let Some(why) = abstain {
                        let line = Obj::new()
                            .s("why", why)
                            .raw("subj", &a.subj)
                            .raw("act", &a.act)
                            .raw("a", &a.brief)
                            .raw("b", &b.brief)
                            .end();
                        writeln!(out.abstain, "{line}").unwrap();
                        st.abstained += 1;
                        continue;
                    }
                    let uncond = a.conds.is_empty()
                        && b.conds.is_empty()
                        && a.excs.is_empty()
                        && b.excs.is_empty()
                        && !a.overrides_truthy
                        && !b.overrides_truthy;
                    let same_act = a.obj_raw.is_some() && a.obj_raw == b.obj_raw;
                    let anaph = a.anaph || b.anaph;
                    let trunc = a.truncated || b.truncated;
                    let ambig = a.readings > 1 || b.readings > 1;
                    let strict_b = uncond && same_act && !ambig && !trunc && !anaph;
                    candidates.push((strict_b, ai, bi));
                }
            }
            candidates.sort_by_key(|c| !c.0); // 안정 정렬: B 먼저, 같은 등급은 입력 순서
            st.capped_pairs += candidates.len().saturating_sub(PAIR_CAP) as u64;
            for &(strict_b, ai, bi) in candidates.iter().take(PAIR_CAP) {
                let (a, b) = (&ns[ai], &ns[bi]);
                let same_act = a.obj_raw.is_some() && a.obj_raw == b.obj_raw;
                let anaph = a.anaph || b.anaph;
                let trunc = a.truncated || b.truncated;
                let ambig = a.readings > 1 || b.readings > 1;
                let grade = if strict_b { "B" } else { "C" };
                let kind = if set2(&a.modal, &b.modal, "OBL", "PROH") {
                    "의무-금지"
                } else if set2(&a.modal, &b.modal, "PERM", "PROH") {
                    "허용-금지"
                } else {
                    "권한 충돌"
                };
                let scope = doc_scope(a, b).unwrap_or_else(|| {
                    if is_ordinance(a) != is_ordinance(b) {
                        // M1: 국가법령과 자치법규 사이의 충돌을 따로 표시한다 (verify#3, #102)
                        "국가-자치 충돌"
                    } else if a.level != b.level {
                        "상위법 충돌"
                    } else {
                        "같은 위계"
                    }
                });
                let head = Obj::new()
                    .s("grade", grade)
                    .s("kind", kind)
                    .s("scope", scope)
                    .raw("subj", &a.subj)
                    .raw("act", &a.act)
                    .raw("a", &a.brief)
                    .raw("b", &b.brief);
                let tail = |o: Obj| {
                    o.b("reading_dependent", ambig)
                        .b("same_act", same_act)
                        .b("readings_truncated", trunc)
                        .b("anaphoric", anaph)
                        .end()
                };
                writeln!(out.conf_strip, "{}", tail(head)).unwrap();
                if let Some(f) = out.conf_full.as_mut() {
                    let head = Obj::new()
                        .s("grade", grade)
                        .s("kind", kind)
                        .s("scope", scope)
                        .raw("subj", &a.subj)
                        .raw("act", &a.act)
                        .raw("a", &a.brief)
                        .raw("b", &b.brief)
                        .raw("a_full", &a.full)
                        .raw("b_full", &b.full);
                    writeln!(f, "{}", tail(head)).unwrap();
                }
                // 묶기(group_conflicts)용 옆 기록: a·b 의 (law, art, law_name, para), kind, scope, grade, 읽기 의존, 절단, a·b 요약
                writeln!(
                    out.side,
                    "[{}, {}, {}, {}, {}, {}, {}, {}, {}]",
                    side_json(a),
                    side_json(b),
                    js(kind),
                    js(scope),
                    js(grade),
                    ambig,
                    trunc,
                    a.brief,
                    b.brief
                )
                .unwrap();
                st.conflicts += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_norm(modal: &str, conds: &[(&str, bool)], excs: &[&str]) -> Norm {
        Norm {
            side: "{}".into(),
            overrides_truthy: false,
            full: "{}".into(),
            brief: "{}".into(),
            law: "ORD1".into(),
            law_name: "테스트 조례".into(),
            level: 5,
            fam: "테스트".into(),
            fam_base: "테스트".into(),
            org: None,
            art: 5000,
            para: "1".into(),
            para_num: 1,
            item: 0,
            sent: Some(0),
            idx: "0".into(),
            role: "main".into(),
            subj: "\"\"".into(),
            act: "\"|사용\"".into(),
            obj_raw: None,
            qual: vec![],
            qual_info: std::cell::OnceCell::new(),
            qual_json: "[]".into(),
            readings: 1,
            truncated: false,
            folded: false,
            anaph: false,
            modal: modal.into(),
            conds: conds.iter().map(|(c, n)| ((*c).into(), *n)).collect(),
            excs: excs.iter().map(|e| (*e).into()).collect(),
            overrides: vec![],
            refs: vec![],
            art_refs: vec![],
            para_refs: vec![],
            deleg: vec![],
            fit: false,
            ext: false,
            doc: String::new(),
            expired: None,
            sig: String::new(),
            text: String::new(),
        }
    }

    fn set_fam(n: &mut Norm, fam: &str) {
        n.fam = js(fam);
        n.fam_base = fam
            .split_once('@')
            .map(|(b, _)| b)
            .unwrap_or(fam)
            .to_string();
        n.org = org_of_fam(fam).map(|org| org.to_string());
    }

    #[test]
    fn cross_org_ordin_only_skips_different_municipalities_m1() {
        // INV-10 양성: 서로 다른 지자체 조례끼리는 충돌 후보에서 뺀다 (verify#3)
        let mut seoul = mk_norm("OBL", &[], &[]);
        set_fam(&mut seoul, "임기시험법@서울특별시");
        let mut busan = mk_norm("PROH", &[], &[]);
        set_fam(&mut busan, "임기시험법@부산광역시");
        assert!(cross_org_ordin(&seoul, &busan));
        // 음성 1: 같은 지자체 조례끼리는 검사한다
        let mut seoul2 = mk_norm("PROH", &[], &[]);
        set_fam(&mut seoul2, "임기시험법@서울특별시");
        assert!(!cross_org_ordin(&seoul, &seoul2));
        // 음성 2: 국가법령(level<5)↔조례 쌍은 검사한다
        let mut national = mk_norm("PROH", &[], &[]);
        national.level = 1;
        set_fam(&mut national, "임기시험법");
        assert!(!cross_org_ordin(&national, &seoul));
        assert!(!cross_org_ordin(&seoul, &national));
        // verify#102: level 4 행정규칙도 기관이 다르면 뺀다
        let mut adm_a = mk_norm("OBL", &[], &[]);
        adm_a.level = 4;
        set_fam(&mut adm_a, "근로자참여법@국립과천과학관");
        let mut adm_b = mk_norm("PROH", &[], &[]);
        adm_b.level = 4;
        set_fam(&mut adm_b, "근로자참여법@국립식량과학원");
        assert!(cross_org_ordin(&adm_a, &adm_b));
        // 같은 기관 행정규칙끼리와 국가법령↔행정규칙은 검사한다
        let mut adm_a2 = mk_norm("PROH", &[], &[]);
        adm_a2.level = 4;
        set_fam(&mut adm_a2, "근로자참여법@국립과천과학관");
        assert!(!cross_org_ordin(&adm_a, &adm_a2));
        assert!(!cross_org_ordin(&national, &adm_a));
        // level 6 국가기관 운영규칙은 자치법규가 아니다
        let mut rule6 = mk_norm("PROH", &[], &[]);
        rule6.level = 6;
        rule6.law_name = "청문회 운영규칙".into();
        set_fam(&mut rule6, "과거사정리법@과거사정리위원회");
        assert!(!is_ordinance(&rule6));
        assert!(is_ordinance(&seoul));
    }

    #[test]
    fn ordinance_scope_and_org_trim_validnb_104() {
        // INV-10: verify#104 validNB 3건마다 양성·음성 대조 쌍을 고정한다.
        let mk = |level: i128, law_name: &str, fam: &str| {
            let mut n = mk_norm("PROH", &[], &[]);
            n.level = level;
            n.law_name = law_name.into();
            set_fam(&mut n, fam);
            n
        };
        // validNB-1 양성: 자치규칙(level 6, 법령명에 조례 없음)은 자치법규다.
        // 제목이 자치단체명으로 시작하는 모양과, 제목엔 없어도 기관이 지자체인 모양 모두.
        assert!(is_ordinance(&mk(
            6,
            "성남시 공유재산 관리 규칙",
            "공유재산법@성남시"
        )));
        assert!(is_ordinance(&mk(
            6,
            "공유재산 관리 규칙",
            "공유재산법@성남시"
        )));
        assert!(is_ordinance(&mk(
            6,
            "서울특별시 조례 시행규칙",
            "시험법@서울특별시"
        )));
        // 2차 validNB-1 (M10 고정): 자치단체명 제목 접두 분기 단독 양성 — 지자체가 아닌
        // 국가기관 org·@ 없음 이어도 제목이 자치단체명으로 시작하면 자치규칙이다.
        assert!(is_ordinance(&mk(
            6,
            "성남시 공유재산 관리 규칙",
            "공유재산법@국토교통부"
        )));
        assert!(is_ordinance(&mk(
            6,
            "성남시 공유재산 관리 규칙",
            "공유재산법"
        )));
        // 같은 양상의 음성 대조: 자치단체명 제목 접두가 없고 기관도 국가기관이면 자치법규가 아니다.
        assert!(!is_ordinance(&mk(
            6,
            "공유재산 관리 규칙",
            "공유재산법@국토교통부"
        )));
        // 2차 validNB-1 (M8 고정): 지자체명 접두·지자체 기관·doc 없이 조례시행규칙 접미만으로 판정되는 양성 및 음성 쌍
        assert!(is_ordinance(&mk(
            6,
            "공유재산 관리 조례 시행규칙",
            "공유재산법"
        )));
        assert!(is_ordinance(&mk(
            6,
            "공유재산관리조례시행규칙",
            "공유재산법"
        )));
        assert!(!is_ordinance(&mk(
            4,
            "공유재산 관리 조례 시행규칙",
            "공유재산법@행정안전부"
        )));
        assert!(!is_ordinance(&mk(6, "공유재산 관리 규칙", "공유재산법")));
        // validNB-1 음성: level 6 국가기관 규칙은 자치법규가 아니다.
        assert!(!is_ordinance(&mk(
            6,
            "청문회 운영규칙",
            "과거사정리법@과거사정리위원회"
        )));
        assert!(!is_ordinance(&mk(
            6,
            "도로의 구조·시설 기준에 관한 규칙",
            "도로법@국토교통부"
        )));
        // validNB-2 음성: 법령명에 조례가 들어간 level 4 국가기관 행정규칙은 자치법규가 아니다.
        assert!(!is_ordinance(&mk(
            4,
            "조례안 검토 지침",
            "지방자치법@행정안전부"
        )));
        // validNB-2 양성 대조: level 5 조례와 doc 가 자치법규인 기록은 자치법규다.
        assert!(is_ordinance(&mk(
            5,
            "서울특별시 임기시험 조례",
            "임기시험법@서울특별시"
        )));
        let mut doc_ordin = mk(4, "조례안 검토 지침", "지방자치법@행정안전부");
        doc_ordin.doc = "ordin".into();
        assert!(is_ordinance(&doc_ordin));
        // validNB-3 양성: 기관명 앞뒤 공백 변형은 같은 기관으로 본다 (norm 경로).
        let adm = mk(4, "노사협의회 운영규정", "근로자참여법@국립과천과학관");
        let adm_sp = mk(4, "노사협의회 운영규정", "근로자참여법@국립과천과학관 ");
        let adm_sp2 = mk(4, "노사협의회 운영규정", "근로자참여법@ 국립과천과학관");
        assert!(!cross_org_ordin(&adm, &adm_sp));
        assert!(!cross_org_ordin(&adm, &adm_sp2));
        // validNB-3 음성: trim 뒤에도 다른 기관은 여전히 다른 기관이고,
        // 내부 공백 차이는 병합하지 않는다 (과잉 병합 방지 최소 범위).
        let other = mk(4, "노사협의회 규정", "근로자참여법@국립식량과학원 ");
        assert!(cross_org_ordin(&adm, &other));
        let inner1 = mk(5, "고성군 건축 조례", "건축법@경상남도 고성군");
        let inner2 = mk(5, "고성군 건축 조례", "건축법@경상남도  고성군");
        assert!(cross_org_ordin(&inner1, &inner2));
        // 공백뿐인 기관 접미는 기관 미상으로 접는다 (빈 접미와 같은 취급).
        assert_eq!(org_of_fam("건축법@  "), None);
        assert_eq!(org_of_fam("건축법@ 고성군 "), Some("고성군"));
    }

    #[test]
    fn spaced_and_compact_local_gov_prefix_and_rec_parity_validnb_104() {
        // verify#104 3차 validNB-1·2·3 (INV-10 양성·음성 대조 + 생산자↔소비자 동치 구속):
        let mk = |level: i128, law_name: &str, fam: &str| {
            let mut n = mk_norm("PROH", &[], &[]);
            n.level = level;
            n.law_name = law_name.into();
            set_fam(&mut n, fam);
            n
        };

        // validNB-1 양성 (띄어쓰기 strip_org 구속): 지자체명+기관 표지로 시작하는 띄어쓰기 제목.
        let pos_spaced = [
            "경기도교육감 소속 지방공무원 인사규칙",
            "서울특별시의회 회의 규칙",
            "성남시교육청 공무원 행동 규칙",
            "종로구 공유재산 관리 규칙",
            "중구 공유재산 관리 규칙",
            "동구 행정기구 설치 규칙",
        ];
        for title in pos_spaced {
            assert!(starts_with_local_gov_name(title), "spaced pos: {title}");
            assert!(
                is_ordinance(&mk(6, title, "시험법@국토교통부")),
                "level6 spaced pos: {title}"
            );
        }

        // validNB-1 음성 (띄어쓰기 !is_non_area 및 비행정구역 구속):
        let neg_spaced = [
            "도시철도 운전규칙",
            "도시철도 건설규칙",
            "철도시설 안전규칙",
            "수도시설 관리 규칙",
            "제도개선 위원회 운영규칙",
            "교육감 소속 공무원 인사규칙",
            "해군 사관학교 설치 조례",
            "반구대암각화 보존 조례",
            "공군 비행안전 규칙",
        ];
        for title in neg_spaced {
            assert!(!starts_with_local_gov_name(title), "spaced neg: {title}");
            assert!(
                !is_ordinance(&mk(6, title, "시험법@국토교통부")),
                "level6 spaced neg: {title}"
            );
        }

        // validNB-2 음성 (붙여쓰기 2·4글자 비자치 접두 오탐 제거 + 3글자 NON_AREA 구속):
        let neg_compact = [
            "해군사관학교설치조례",
            "해군사관학교운영규칙",
            "반구대암각화보존조례",
            "반구대암각화보존규칙",
            "교도관직무규칙",
            "재판연구원규칙",
            "의회지도자상건립등에관한규칙",
            "육군사관학교운영규칙",
            "공군비행안전규칙",
            "도시군계획시설규칙",
            "도시철도운전규칙",
            "철도구난규칙",
            "철도건설규칙",
            "도로의구조·시설기준에관한규칙",
        ];
        for title in neg_compact {
            assert!(!starts_with_local_gov_name(title), "compact neg: {title}");
            assert!(
                !is_ordinance(&mk(6, title, "시험법@국토교통부")),
                "level6 compact neg: {title}"
            );
        }

        // validNB-2 양성 대조 (붙여쓰기 2글자 5대 자치구·3~4자 시군구·광역지자체 회귀 금지):
        let pos_compact = [
            "중구공유재산관리규칙",
            "동구행정기구설치규칙",
            "서구사무인계인수규칙",
            "남구지방공무원근무규칙",
            "북구통반설치규칙",
            "성남시공유재산관리규칙",
            "충청남도사무위임규칙",
            "양평군공유재산관리규칙",
            "종로구공유재산관리규칙",
            "남양주시공유재산관리규칙",
            "대구광역시공유재산관리규칙",
            "청도군공유재산관리규칙",
            "세종특별자치시공유재산관리규칙",
        ];
        for title in pos_compact {
            assert!(starts_with_local_gov_name(title), "compact pos: {title}");
            assert!(
                is_ordinance(&mk(6, title, "시험법@국토교통부")),
                "level6 compact pos: {title}"
            );
        }

        // validNB-3 drift=0 교차 단언: 생산자 klaw-rec 와 소비자 klaw-norm 판정이 전 표본 일치해야 한다.
        for title in pos_spaced
            .into_iter()
            .chain(neg_spaced)
            .chain(neg_compact)
            .chain(pos_compact)
        {
            assert_eq!(
                starts_with_local_gov_name(title),
                klaw_rec::rec::starts_with_local_gov_name(title),
                "starts_with_local_gov_name drift on {title:?}"
            );
        }
    }

    #[test]
    fn specialis_resolves_general_perm_and_exception_nopower() {
        let g = mk_norm("PERM", &[], &[]);
        let s = mk_norm("NOPOWER", &[], &["본"]);
        assert!(is_specialis(&g, &s));
        assert!(!is_specialis(&s, &g));
        assert_eq!(resolved(&g, &s).as_deref(), Some(SPECIALIS_WHY));

        // 예외 집합이 서로 다른 두 규범은 특칙 관계가 아니므로 해소하지 않는다.
        let s2 = mk_norm("NOPOWER", &[], &["배우자"]);
        assert!(!is_specialis(&s, &s2));
        assert_eq!(resolved(&s, &s2), None);

        // 중복 원소만 더 많은 동일 조건·예외 집합은 엄격 부분집합이 아니어야 한다.
        let dup = mk_norm("NOPOWER", &[], &["본", "본"]);
        assert!(!is_specialis(&s, &dup));
        assert!(!is_specialis(&dup, &s));
    }

    #[test]
    fn override_direction_does_not_invert_when_a_has_unrelated_override_or_proviso() {
        // a 는 제9조에 대한 특칙이자 단서(proviso)이지만, b 가 제5조(a)를 명시적으로 특칙으로 배제한다 (#533).
        let mut a = mk_norm("OBL", &[], &[]);
        a.law = "\"L1\"".into();
        a.art = 5000;
        a.para = "1".into();
        a.role = "proviso".into();
        a.overrides = vec!["제9조에도 불구하고".into()];
        a.refs = vec!["제9조".into()];
        a.full = r#"{"id":"A","conds":[]}"#.into();

        let mut b = mk_norm("PROH", &[], &[]);
        b.law = "\"L1\"".into();
        b.art = 6000;
        b.para = "1".into();
        b.overrides = vec!["제5조에도 불구하고".into()];
        b.refs = vec!["제5조".into()];
        b.full = r#"{"id":"B","conds":[]}"#.into();

        let r = resolved_detail(&a, &b).expect("b 가 a 를 가리키는 특칙");
        assert_eq!(r.kind, ResolvedKind::Override { spec_is_a: false });

        // 상호 특칙이면 임의로 한쪽을 특칙으로 고르지 않는다.
        a.overrides.push("제6조에도 불구하고".into());
        a.refs.push("제6조".into());
        assert_eq!(resolved_detail(&a, &b), None);
    }

    #[test]
    fn deleg_level_resolves_admin_rules_and_ordinance_579() {
        for (tag, lv) in [
            ("위임:고시", 4i128),
            ("위임:훈령", 4),
            ("위임:예규", 4),
            ("위임:지침", 4),
            ("위임:조례", 5),
        ] {
            let mut upper = mk_norm("OBL", &[], &[]);
            upper.law = "\"L1\"".into();
            upper.law_name = "환경시험법".into();
            upper.level = 1;
            set_fam(&mut upper, "환경시험법");
            upper.art = 5000;
            upper.deleg = vec![tag.into()];

            let mut lower = mk_norm("PROH", &[], &[]);
            lower.law = "\"A1\"".into();
            lower.law_name = "환경시험법 세부기준 고시".into();
            lower.level = lv;
            set_fam(&mut lower, "환경시험법");
            lower.art = 3000;
            lower.art_refs = vec!["법 제5조".into()];
            lower.refs = vec!["법 제5조".into()];

            let r =
                resolved_detail(&upper, &lower).expect("상위법 위임에 따른 하위법령/행정규칙 해소");
            assert!(matches!(r.kind, ResolvedKind::Deleg { .. }), "tag={tag}");
        }
    }

    #[test]
    fn multi_deleg_matches_second_element_and_appends_matched_atom() {
        let mut parent = mk_norm("PERM", &[], &[]);
        parent.law = "\"L1\"".into();
        parent.law_name = "시험법".into();
        parent.level = 1;
        parent.art = 3000;
        parent.deleg = vec!["D1:대통령령".into(), "D2:부령".into()];
        parent.full = r#"{"conds":[],"deleg":["D1:대통령령","D2:부령"]}"#.into();

        let mut rule = mk_norm("PROH", &[], &[]);
        rule.law = "\"L3\"".into();
        rule.law_name = "시험법 시행규칙".into();
        rule.level = 3;
        rule.art = 4000;
        rule.para_refs = vec!["법 제3조".into()];
        rule.full = r#"{"conds":[]}"#.into();

        let r = resolved_detail(&parent, &rule).expect("두 번째 deleg(부령) 매칭");
        assert_eq!(
            r.kind,
            ResolvedKind::Deleg {
                pos_is_a: true,
                atom: "D2:부령".into()
            }
        );
        let full = parent.with_deleg_full("D2:부령");
        assert!(full.contains(r#"["D2:부령", false]"#));
    }

    #[test]
    fn ref_points_to_and_cited_parent_arts_handle_relative_prefixes_and_ranges() {
        // #555: 상대 접두어('법 제N조', '영 제N조', '조례 제N조')와 범위('제2조부터 제5조까지')
        assert!(ref_points_to(&["법 제6조".into()], 6000, "갑법", false));
        assert!(ref_points_to(
            &["같은 법 제6조".into()],
            6000,
            "갑법",
            false
        ));
        assert!(ref_points_to(
            &["영 제4조".into()],
            4000,
            "갑법 시행령",
            false
        ));
        assert!(!ref_points_to(
            &["법 제4조".into()],
            4000,
            "갑법 시행령",
            false
        ));
        assert!(ref_points_to(
            &["제2조부터 제5조까지".into()],
            3000,
            "",
            true
        ));
        assert!(!ref_points_to(
            &["제2조, 제5조부터 제7조까지".into()],
            3000,
            "",
            true
        ));
        assert!(ref_points_to(
            &["법 제2조부터 제4조까지".into()],
            3000,
            "갑법",
            false
        ));

        let decree_refs = vec!["영 제3조부터 제5조까지".into()];
        let arts = cited_parent_arts(&decree_refs, "갑법 시행령");
        assert!(arts.contains(&3000) && arts.contains(&4000) && arts.contains(&5000));
        assert!(cited_parent_arts(&["영 제3조".into()], "갑법").is_empty());
    }

    #[test]
    fn art_item_para_codes_expand_wide_and_branch_ranges() {
        // #23: 상한(조 200·가지/항 100)을 넘는 범위도 중간 단위를 빠뜨리지 않는다.
        let arts = extract_art_codes("제1조부터 제300조까지");
        assert_eq!(arts.len(), 300);
        assert!(arts.contains(&150_000));
        let paras = extract_para_nums("제1항부터 제150항까지");
        assert_eq!(paras.len(), 150);
        assert!(paras.contains(&75));
        // 호 가지 범위도 조 가지 범위와 같이 전개한다.
        assert_eq!(
            extract_item_codes("제1호의1부터 제1호의3까지"),
            vec![1001, 1002, 1003]
        );
        assert_eq!(
            extract_art_codes("제1조의1부터 제1조의3까지"),
            vec![1001, 1002, 1003]
        );
        // 대조: 범위 밖 단위는 들어가지 않는다.
        assert!(!arts.contains(&301_000));
        assert!(!extract_item_codes("제1호의1부터 제1호의3까지").contains(&1004));
    }

    #[test]
    fn mixed_branch_main_ranges_expand_middle_main_codes() {
        // 가지번호↔주번호 혼합 끝점도 중간 주번호를 빠뜨리지 않는다.
        assert_eq!(
            extract_art_codes("제1조의2부터 제3조까지"),
            vec![1002, 2000, 3000]
        );
        assert_eq!(
            extract_art_codes("제1조부터 제3조의2까지"),
            vec![1000, 2000, 3000, 3001, 3002]
        );
        assert_eq!(
            extract_item_codes("제1호의2부터 제3호까지"),
            vec![1002, 2000, 3000]
        );
    }

    #[test]
    #[should_panic(expected = "역방향 조·호 범위다")]
    fn reversed_range_is_not_folded_to_endpoints() {
        let _ = extract_art_codes("제5조부터 제1조까지");
    }

    #[test]
    #[should_panic(expected = "역방향 항 범위다")]
    fn reversed_para_range_is_not_folded_to_endpoints() {
        let _ = extract_para_nums("제5항부터 제1항까지");
    }

    #[test]
    #[should_panic(expected = "가지번호가 1 미만이다")]
    fn branch_zero_is_not_folded_to_main_code() {
        let _ = extract_art_codes("제1조의0");
    }

    #[test]
    #[should_panic(expected = "가지번호가 코드 자리(1000)를 넘는다")]
    fn branch_at_code_digit_is_rejected() {
        let _ = extract_art_codes("제1조의1000");
    }

    #[test]
    #[should_panic(expected = "주번호가 1 미만이다")]
    fn main_zero_is_rejected() {
        let _ = extract_art_codes("제0조");
    }

    #[test]
    #[should_panic(expected = "범위 전개 상한")]
    fn absurd_para_range_width_is_not_silently_truncated() {
        let _ = extract_para_nums("제1항부터 제999999항까지");
    }

    #[test]
    #[should_panic(expected = "조·호 코드가 i128 범위를 넘는다")]
    fn art_code_overflow_is_not_folded_to_a_shared_marker() {
        // 서로 다른 거대 조 번호가 같은 i128::MIN 표지로 접히면 서로를
        // 가리킨 것으로 오판한다. 표지 대신 오류로 드러낸다 (#23).
        let huge = "9".repeat(40);
        let _ = extract_art_codes(&format!("제{huge}조"));
    }

    #[test]
    #[should_panic(expected = "항 번호가 i128 범위를 넘는다")]
    fn para_number_overflow_is_not_silently_skipped() {
        let huge = "9".repeat(40);
        let _ = extract_para_nums(&format!("제{huge}항"));
    }

    #[test]
    #[should_panic(expected = "범위 전개 상한")]
    fn absurd_range_width_is_not_silently_truncated() {
        let _ = extract_art_codes("제1조부터 제999999조까지");
    }

    #[test]
    fn proviso_requires_same_item_and_adjacent_sent() {
        // #558: 다른 호 단서 및 비인접 문장 단서는 본문을 해소하지 않는다
        let mut a = mk_norm("OBL", &[], &[]);
        a.item = 1000;
        a.sent = Some(0);
        a.role = "main".into();

        let mut b = mk_norm("PROH", &[], &[]);
        b.item = 2000;
        b.sent = Some(1);
        b.role = "proviso".into();
        assert_eq!(resolved_detail(&a, &b), None);

        b.item = 1000;
        b.sent = Some(2);
        assert_eq!(resolved_detail(&a, &b), None);

        b.sent = Some(1);
        assert_eq!(
            resolved_detail(&a, &b).map(|r| r.kind),
            Some(ResolvedKind::Proviso { spec_is_a: false })
        );
    }

    #[test]
    fn exception_graph_resolves_adjacent_para_conditional_opposite_933() {
        // #933: 제5조 제1항 본칙, 제2항 "다음 각 호의 경우 요청할 수 없다" 예외
        let mut g = mk_norm("OBL", &[("필요하다고인정", false)], &[]);
        g.law = "\"L1\"".into();
        g.art = 5000;
        g.para_num = 1;
        g.text = "필요하다고 인정하는 경우에는 요청해야 한다".into();
        let mut s = mk_norm("PROH", &[("다음각호의어느하나에해당", false)], &[]);
        s.law = "\"L1\"".into();
        s.art = 5000;
        s.para_num = 2;
        s.text = "다음 각 호의 어느 하나에 해당하는 경우에는 요청할 수 없다".into();
        assert!(exception_of(&g, &s));
        assert!(!exception_of(&s, &g));
        assert_eq!(
            resolved_detail(&g, &s).map(|r| r.kind),
            Some(ResolvedKind::Exception { spec_is_a: false })
        );
        let edges = exception_graph(&[g, s]);
        assert!(edges.contains(&(1, 0)));
    }

    #[test]
    fn exception_graph_rejects_unconditional_or_distant_933() {
        let mut g = mk_norm("OBL", &[], &[]);
        g.law = "\"L1\"".into();
        g.art = 5000;
        g.para_num = 1;
        // 무조건 반대 양상은 예외로 숨기지 않는다
        let mut s = mk_norm("PROH", &[], &[]);
        s.law = "\"L1\"".into();
        s.art = 5000;
        s.para_num = 2;
        s.text = "다음 각 호의 경우에는 할 수 없다".into();
        assert!(!exception_of(&g, &s));
        // 떨어진 항은 간선이 아니다
        s.conds = vec![("경우".into(), false)];
        s.para_num = 4;
        assert!(!exception_of(&g, &s));
        // 다른 법령은 간선이 아니다
        s.para_num = 2;
        s.law = "\"L2\"".into();
        assert!(!exception_of(&g, &s));
        // 표지 문구가 없으면 간선이 아니다
        s.law = "\"L1\"".into();
        s.text = "할 수 없다".into();
        assert!(!exception_of(&g, &s));
    }

    #[test]
    fn exception_graph_adjacent_article_codes_933() {
        let mk = |art: i128, modal: &str| {
            let mut n = mk_norm(modal, &[("조건", false)], &[]);
            n.law = "\"L1\"".into();
            n.art = art;
            n.text = "다음 각 호의 경우에는 할 수 없다".into();
            n
        };
        let g = mk(5000, "OBL");
        // 제5조 -> 제6조: 인접 조
        assert!(exception_of(&g, &mk(6000, "PROH")));
        // 제5조의2 -> 제5조의3: 같은 조의 다음 가지조
        let g2 = mk(5002, "OBL");
        assert!(exception_of(&g2, &mk(5003, "PROH")));
        // 제5조의2 -> 제6조의2: 제6조가 사이에 있어 인접 조가 아니다
        assert!(!exception_of(&g2, &mk(6002, "PROH")));
        // 떨어진 조는 간선이 아니다
        assert!(!exception_of(&g, &mk(7000, "PROH")));
    }

    #[test]
    fn exception_does_not_override_explicit_specialis_rule_933() {
        // a(제5조 OBL)가 "제6조에도 불구하고"로 b(제6조 PROH 조건부)를 명시 특칙으로 덮는다.
        // 인접 조 예외 규칙이 앞서면 우선 방향이 반대로 뒤집히므로, 명시 특칙이 먼저여야 한다.
        let mut a = mk_norm("OBL", &[("신청", false)], &[]);
        a.law = "\"L1\"".into();
        a.art = 5000;
        a.para_num = 1;
        a.text = "제6조에도 불구하고 허가해야 한다".into();
        a.overrides = vec!["제6조에도 불구하고".into()];
        let mut b = mk_norm("PROH", &[("사유", false)], &[]);
        b.law = "\"L1\"".into();
        b.art = 6000;
        b.para_num = 1;
        b.text = "다음 각 호의 경우에는 허가할 수 없다".into();
        assert!(exception_of(&a, &b));
        assert_eq!(
            resolved_detail(&a, &b).map(|r| r.kind),
            Some(ResolvedKind::Override { spec_is_a: true })
        );
    }

    #[test]
    fn exception_rejects_override_targeting_other_article_933() {
        // 제6조가 "제1조에도 불구하고"인 특칙이면 제5조의 예외로 가로채지 않는다.
        let mut g = mk_norm("OBL", &[], &[]);
        g.law = "\"L1\"".into();
        g.art = 5000;
        g.para_num = 1;
        let mut s = mk_norm("PROH", &[("사유", false)], &[]);
        s.law = "\"L1\"".into();
        s.art = 6000;
        s.para_num = 1;
        s.text = "제1조에도 불구하고 허가할 수 없다".into();
        s.overrides = vec!["제1조에도 불구하고".into()];
        assert!(!exception_of(&g, &s));
        // 같은 문구가 본칙을 가리키면 간선이다.
        s.text = "제5조에도 불구하고 허가할 수 없다".into();
        s.overrides = vec!["제5조에도 불구하고".into()];
        assert!(exception_of(&g, &s));
    }

    #[test]
    fn exception_weak_marker_and_adjacent_article_bounds_933() {
        // 본칙도 조건부이고 약한 표지뿐이면 독립 제한·실제 충돌과 구별되지 않는다.
        let mut g = mk_norm("OBL", &[("A", false)], &[]);
        g.law = "\"L1\"".into();
        g.art = 5000;
        g.para_num = 1;
        g.text = "A인 경우에는 하여야 한다".into();
        let mut s = mk_norm("PROH", &[("B", false)], &[]);
        s.law = "\"L1\"".into();
        s.art = 5000;
        s.para_num = 2;
        s.text = "B인 경우에는 할 수 없다".into();
        assert!(!exception_of(&g, &s));
        // 강한 표지(띄어쓰기 없는 "다음 각호")면 간선이다.
        s.text = "다음 각호의 어느 하나에 해당하면 할 수 없다".into();
        assert!(exception_of(&g, &s));
        // "예외 없이"는 예외 표지가 아니다.
        s.text = "예외 없이 B인 경우에는 할 수 없다".into();
        assert!(!exception_of(&g, &s));
        // 본칙이 무조건이어도 부정 표현(공백 변형 포함)은 약한 표지와 함께 예외가 아니다.
        let mut g0 = mk_norm("OBL", &[], &[]);
        g0.law = "\"L1\"".into();
        g0.art = 5000;
        g0.para_num = 1;
        let mut s0 = mk_norm("PROH", &[("B", false)], &[]);
        s0.law = "\"L1\"".into();
        s0.art = 5000;
        s0.para_num = 2;
        for neg in [
            "예외 없이 B인 경우에는 할 수 없다",
            "예외  없이 B인 경우에는 할 수 없다",
            "예외가 없이 B인 경우에는 할 수 없다",
        ] {
            s0.text = neg.into();
            assert!(!exception_of(&g0, &s0), "부정 표현을 표지로 읽음: {neg}");
        }
        // 부정 표현이 없으면 본칙 무조건 + 약한 표지로 간선이다.
        s0.text = "B인 경우에는 할 수 없다".into();
        assert!(exception_of(&g0, &s0));
        // 인접 조라도 뒤 조의 셋째 항은 본칙 바로 뒤가 아니다.
        s.art = 6000;
        s.para_num = 3;
        s.text = "다음 각 호의 경우에는 할 수 없다".into();
        assert!(!exception_of(&g, &s));
        s.para_num = 1;
        assert!(exception_of(&g, &s));
        // 조 코드 0은 제1조와 인접 조가 아니다.
        g.art = 0;
        s.art = 1000;
        assert!(!exception_of(&g, &s));
    }

    #[test]
    fn proviso_expanded_into_items_resolves_main_of_same_para() {
        // #952: 청원경찰법 제10조의5 제1항 꼴. 본문(호 0)과 "다만, 다음 각 호 …" 단서의 호
        let mut a = mk_norm("PERM", &[("감축필요", false)], &[]);
        a.sent = Some(0);
        let mut b = mk_norm("NOPOWER", &[("특수경비원배치", false)], &[]);
        b.role = "proviso".into();
        b.item = 1000;
        b.sent = Some(1);
        b.folded = true;
        assert_eq!(
            resolved_detail(&a, &b).map(|r| r.kind),
            Some(ResolvedKind::Proviso { spec_is_a: false })
        );
        assert_eq!(
            resolved_detail(&b, &a).map(|r| r.kind),
            Some(ResolvedKind::Proviso { spec_is_a: true })
        );
        // 펼쳐진 단서가 아닌 호 내부 단서는 항 본문을 해소하지 않는다 (#558)
        b.folded = false;
        assert_eq!(resolved_detail(&a, &b).map(|r| r.kind), None);
        // 펼쳐졌어도 본문과 비인접한 문장이면 해소하지 않는다
        b.folded = true;
        b.sent = Some(3);
        assert_eq!(resolved_detail(&a, &b).map(|r| r.kind), None);
        // 문장 번호를 모르면 인접을 확인할 수 없어 해소하지 않는다
        b.sent = None;
        assert_eq!(resolved_detail(&a, &b).map(|r| r.kind), None);
        // 다른 항의 단서 호는 묶지 않는다
        b.sent = Some(1);
        b.para = "2".into();
        b.para_num = 2;
        assert_eq!(resolved_detail(&a, &b).map(|r| r.kind), None);
    }

    #[test]
    fn independent_conditions_abstain_but_equal_or_nested_do_not() {
        // #952: 조건 X 의 허용과 조건 Y 의 금지는 X·Y 동시 성립을 가정해야 충돌이다
        let a = mk_norm("PERM", &[("공무상방문", false)], &[]);
        let b = mk_norm("PROH", &[("견학목적방문", false)], &[]);
        assert!(independent_conds(&a, &b));
        // 조건이 같으면 충돌 후보로 남는다
        let b2 = mk_norm("PROH", &[("공무상방문", false)], &[]);
        assert!(!independent_conds(&a, &b2));
        // 포함 관계(더 구체적인 쪽)도 남는다
        let b3 = mk_norm("PROH", &[("공무상방문", false), ("야간", false)], &[]);
        assert!(!independent_conds(&a, &b3));
        // 한쪽이 무조건이면 남는다
        let b4 = mk_norm("PROH", &[], &[]);
        assert!(!independent_conds(&a, &b4));
        // 극성이 다르면 다른 원자다
        let b5 = mk_norm("PROH", &[("공무상방문", true)], &[]);
        assert!(independent_conds(&a, &b5));
    }

    #[test]
    fn next_items_condition_is_local_to_its_paragraph() {
        // #952: 제1항 "다음 각 호의 어느 하나에 해당"과 제2항의 같은 문구는 다른 목록이다
        let a = mk_norm("PERM", &[("다음각호의어느하나에해당", false)], &[]);
        let mut b = mk_norm("NOPOWER", &[("다음각호의어느하나에해당", false)], &[]);
        assert!(!independent_conds(&a, &b));
        b.para = "2".into();
        b.para_num = 2;
        assert!(independent_conds(&a, &b));
        // 명시한 항의 각 호는 지역 원자가 아니다
        let c = mk_norm("PERM", &[("제1항각호의어느하나에해당", false)], &[]);
        let mut d = mk_norm("NOPOWER", &[("제1항각호의어느하나에해당", false)], &[]);
        d.para = "2".into();
        assert!(!independent_conds(&c, &d));
        // "다음 각 목"은 호 단위 목록이다: 같은 항이라도 다른 호면 다른 원자다
        let mut e = mk_norm("PERM", &[("다음각목의어느하나에해당", false)], &[]);
        e.item = 1000;
        let mut f = mk_norm("NOPOWER", &[("다음각목의어느하나에해당", false)], &[]);
        f.item = 1000;
        assert!(!independent_conds(&e, &f));
        f.item = 2000;
        assert!(independent_conds(&e, &f));
        // 국소화는 특별규정 포함 검사와 배타 조건 검사에도 적용된다
        let g = mk_norm("PERM", &[("다음각호의어느하나에해당", false)], &[]);
        let mut s = mk_norm(
            "NOPOWER",
            &[("다음각호의어느하나에해당", false), ("야간", false)],
            &[],
        );
        assert!(is_specialis(&g, &s));
        s.para = "2".into();
        s.para_num = 2;
        assert!(!is_specialis(&g, &s));
        let p = mk_norm("PERM", &[("다음각호의어느하나에해당", false)], &[]);
        let mut q = mk_norm("PROH", &[], &["다음각호의어느하나에해당"]);
        assert!(!compatible_sig(&p, &q));
        q.para = "2".into();
        q.para_num = 2;
        assert!(compatible_sig(&p, &q));
    }

    #[test]
    fn sig_bucket_localizes_next_items_and_moks_order_independently() {
        let tmp = std::env::temp_dir().join(format!("klaw_norm_sig_952_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let rec = |idx: usize, para: i64, item: i64, modal: &str, conds: &str, excs: &str| {
            format!(
                "{{\"law\":\"L1\",\"law_name\":\"시험지침\",\"level\":4,\"fam\":\"시험지침\",\"art\":5000,\"para\":{para},\"item\":{item},\"sent\":0,\"role\":\"main\",\"subj\":\"청장\",\"act\":\"공탁\",\"obj_raw\":\"보상금\",\"qual\":[],\"text\":\"청장은 보상금을 공탁한다.\",\"reading\":0,\"readings\":1,\"truncated\":false,\"anaph_res\":false,\"folded\":false,\"idx\":{idx},\"mod\":\"{modal}\",\"conds\":{conds},\"deleg\":[],\"overrides\":[],\"excs\":{excs},\"refs\":[],\"art_refs\":[],\"para_refs\":[]}}\n"
            )
        };
        let run_shard = |name: &str, body: &str| -> (Stats, String, String, String, String) {
            let p = tmp.join(name);
            std::fs::write(&p, body).unwrap();
            let mut st = Stats::default();
            let mut cs = Vec::new();
            let mut cf = Vec::new();
            let mut side = Vec::new();
            let mut rs = Vec::new();
            let mut rf = Vec::new();
            let mut ce = Vec::new();
            let mut ab = Vec::new();
            {
                let mut out = NormOut {
                    conf_strip: &mut cs,
                    conf_full: Some(&mut cf),
                    side: &mut side,
                    res_strip: &mut rs,
                    res_full: Some(&mut rf),
                    certs: Some(&mut ce),
                    abstain: &mut ab,
                };
                check_norm_shard(p.to_str().unwrap(), &mut st, &mut out);
            }
            (
                st,
                String::from_utf8(cs).unwrap(),
                String::from_utf8(rs).unwrap(),
                String::from_utf8(ce).unwrap(),
                String::from_utf8(ab).unwrap(),
            )
        };

        // 1) "다음 각 호": 제1항 PERM 과 제2항 PERM 이 같은 원문 조건을 가져도 서명 버킷이 분리되어야 한다.
        let p1 = rec(
            0,
            1,
            0,
            "PERM",
            "[[\"다음각호의어느하나에해당\",false]]",
            "[]",
        );
        let p2 = rec(
            1,
            2,
            0,
            "PERM",
            "[[\"다음각호의어느하나에해당\",false]]",
            "[]",
        );
        let n1 = rec(2, 1, 0, "PROH", "[]", "[\"다음각호의어느하나에해당\"]");
        let (st_fwd, cs_fwd, rs_fwd, ce_fwd, ab_fwd) =
            run_shard("ho_fwd.jsonl", &format!("{p1}{p2}{n1}"));
        let (st_rev, cs_rev, rs_rev, ce_rev, ab_rev) =
            run_shard("ho_rev.jsonl", &format!("{p2}{p1}{n1}"));
        assert_eq!(
            st_fwd.resolved, 1,
            "제1항 쌍만 배타 해소되어야 한다: {rs_fwd}"
        );
        assert_eq!(
            st_fwd.certs, 1,
            "제1항 배타 인증서 1건이어야 한다: {ce_fwd}"
        );
        assert_eq!(
            st_fwd.conflicts, 1,
            "제2항 쌍은 제1항 배타 버킷에 묻히면 안 된다: {cs_fwd}"
        );
        assert_eq!(st_fwd.abstained, 0, "{ab_fwd}");
        assert!(
            rs_fwd.contains("\"pairs\": 1"),
            "버킷 크기가 2로 합쳐지면 안 된다: {rs_fwd}"
        );
        assert_eq!(
            (
                st_rev.resolved,
                st_rev.certs,
                st_rev.conflicts,
                st_rev.abstained
            ),
            (1, 1, 1, 0)
        );
        assert_eq!(
            (cs_fwd, rs_fwd, ce_fwd, ab_fwd),
            (cs_rev, rs_rev, ce_rev, ab_rev)
        );

        // 2) "다음 각 목": 같은 항 안에서도 제1호와 제2호 서명 버킷이 분리되어야 한다.
        let m1 = rec(
            10,
            1,
            1000,
            "PERM",
            "[[\"다음각목의어느하나에해당\",false]]",
            "[]",
        );
        let m2 = rec(
            11,
            1,
            2000,
            "PERM",
            "[[\"다음각목의어느하나에해당\",false]]",
            "[]",
        );
        let mn1 = rec(12, 1, 1000, "PROH", "[]", "[\"다음각목의어느하나에해당\"]");
        let (mst_fwd, mcs_fwd, mrs_fwd, mce_fwd, _) =
            run_shard("mok_fwd.jsonl", &format!("{m1}{m2}{mn1}"));
        let (mst_rev, mcs_rev, mrs_rev, mce_rev, _) =
            run_shard("mok_rev.jsonl", &format!("{m2}{m1}{mn1}"));
        assert_eq!(
            (mst_fwd.resolved, mst_fwd.certs, mst_fwd.conflicts),
            (1, 1, 1)
        );
        assert_eq!(
            (mst_rev.resolved, mst_rev.certs, mst_rev.conflicts),
            (1, 1, 1)
        );
        assert_eq!((mcs_fwd, mrs_fwd, mce_fwd), (mcs_rev, mrs_rev, mce_rev));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn general_reservation_exception_abstains_only_for_bare_law_reference() {
        // #952: "법령 및 지침에 의하지 아니하고는 … 제한할 수 없다"
        assert!(general_reservation("및((법령,지침)에의)"));
        assert!(general_reservation("법령에 따른 경우"));
        assert!(!general_reservation("제14조에 따른 경우"));
        assert!(!general_reservation("규정(2)에 따른 경우"));
        assert!(!general_reservation("공표된통계"));
        assert!(!general_reservation(""));
        let pos = mk_norm("PERM", &[("각호해당", false)], &[]);
        let neg = mk_norm("NOPOWER", &[], &["및((법령,지침)에의)"]);
        assert!(reserved_by_law(&pos, &neg));
        let mut other = mk_norm("PERM", &[], &[]);
        other.law = "ORD2".into();
        assert!(!reserved_by_law(&other, &neg));
        let neg2 = mk_norm("NOPOWER", &[], &["공표된통계"]);
        assert!(!reserved_by_law(&pos, &neg2));
        // 허용 쪽에만 일반 유보 예외가 있으면 보류하지 않는다 (대칭 호출도 거짓)
        let pos_exc = mk_norm("PERM", &[], &["법령에 따른 경우"]);
        let neg_plain = mk_norm("PROH", &[], &[]);
        assert!(!reserved_by_law(&pos_exc, &neg_plain));
        assert!(!reserved_by_law(&neg_plain, &pos_exc));
        // "다른 법령" 유보는 다른 법령 상대만 보류하고 같은 법령 상대는 보류하지 않는다
        let neg_other = mk_norm("NOPOWER", &[], &["다른법령에 따른 경우"]);
        assert!(reserved_by_law(&other, &neg_other));
        assert!(!reserved_by_law(&pos, &neg_other));
        // "다른 법률" 유보는 다른 법률(위계 1 이하) 상대만 보류한다
        let neg_statute = mk_norm("NOPOWER", &[], &["다른법률에 따른 경우"]);
        let mut other_statute = mk_norm("PERM", &[], &[]);
        other_statute.law = "ORD2".into();
        other_statute.level = 1;
        assert!(reserved_by_law(&other_statute, &neg_statute));
        assert!(!reserved_by_law(&other, &neg_statute));
        assert!(!reserved_by_law(&pos, &neg_statute));
    }

    #[test]
    fn ordinance_bare_statute_reservation_abstains_against_higher_national_statute_m1() {
        // M1 verify#3: 조례 금지의 "법령에 따른 경우" 유보는 상위 국가법령(법률·대통령령·부령)을 가리킨다.
        let ord_neg = mk_norm("PROH", &[], &["법령에따른"]);
        let mut statute = mk_norm("OBL", &[], &[]);
        statute.law = "N1".into();
        statute.law_name = "시험법".into();
        statute.level = 1;
        assert!(
            reserved_by_law(&statute, &ord_neg),
            "조례의 법령 유보는 법률 상대를 보류해야 한다"
        );
        // "법령 및 지침에 따른" 복합 유보(생산자 원자)도 같은 법령 유보다.
        let ord_neg2 = mk_norm("PROH", &[], &["및(법령,지침에따른)"]);
        assert!(reserved_by_law(&statute, &ord_neg2));
        // 대통령령(level 2)·부령(level 3)도 법령이다.
        for lv in [2i128, 3] {
            let mut lower = mk_norm("PERM", &[], &[]);
            lower.law = format!("L{lv}");
            lower.level = lv;
            assert!(
                reserved_by_law(&lower, &ord_neg),
                "level {lv} 국가법령 상대"
            );
        }
        // 음성: 행정규칙(level 4)은 법령이 아니다.
        let mut admin = mk_norm("PERM", &[], &[]);
        admin.law = "A1".into();
        admin.level = 4;
        admin.org = Some("국토교통부".into());
        assert!(
            !reserved_by_law(&admin, &ord_neg),
            "행정규칙은 법령 유보에 들지 않는다"
        );
        // 음성: "지침에 따른"만 있는 유보는 법령 유보가 아니다.
        let ord_guide = mk_norm("PROH", &[], &["지침에따른"]);
        assert!(!reserved_by_law(&statute, &ord_guide));
        // 음성: 방향 — 국가법령 쪽의 같은 유보는 하위 조례를 가리키지 않는다.
        let mut stat_neg = mk_norm("PROH", &[], &["법령에따른"]);
        stat_neg.law = "N2".into();
        stat_neg.law_name = "시험법".into();
        stat_neg.level = 1;
        let mut ord_pos = mk_norm("PERM", &[], &[]);
        ord_pos.law = "O1".into();
        ord_pos.level = 5;
        assert!(
            !reserved_by_law(&ord_pos, &stat_neg),
            "국가법령의 유보는 조례 상대를 보류하지 않는다"
        );
        // 음성: 같은 위계 조례(level 5)는 법령이 아니다. 자치규칙(level 6)의 유보는 국가법령에 든다.
        assert!(
            !reserved_by_law(&ord_pos, &ord_neg),
            "조례 상대는 법령 유보에 들지 않는다"
        );
        // verify#182 NB-2: pos_is_higher_statute 의 !is_ordinance(pos) 가드 pin —
        // 자치법규 표지(doc=ordin)가 붙은 양성은 위계가 낮아도(level 3) 국가법령이 아니다.
        let mut ord_doc3 = mk_norm("PERM", &[], &[]);
        ord_doc3.law = "O3".into();
        ord_doc3.level = 3;
        ord_doc3.doc = "ordin".into();
        assert!(
            !reserved_by_law(&ord_doc3, &ord_neg),
            "자치법규 표지 양성은 법령 유보에 들지 않는다"
        );
        let mut rule6_neg = mk_norm("PROH", &[], &["법령에따른"]);
        rule6_neg.law = "O2".into();
        rule6_neg.level = 6;
        rule6_neg.doc = "ordin".into();
        assert!(reserved_by_law(&statute, &rule6_neg));
        assert!(
            !reserved_by_law(&ord_pos, &rule6_neg),
            "자치규칙 유보도 조례 상대는 보류하지 않는다"
        );
        // 음성: 종전 동작 유지 — 국가법령(시행령) 쪽의 "법령에 따른" 유보는 다른 국가법령 상대를 보류하지 않는다.
        let mut decree_neg = mk_norm("PROH", &[], &["법령에따른"]);
        decree_neg.law = "D2".into();
        decree_neg.law_name = "시험법 시행령".into();
        decree_neg.level = 2;
        assert!(
            !reserved_by_law(&statute, &decree_neg),
            "국가법령 상호 간 종전 동작 유지"
        );
    }

    #[test]
    fn ordinance_bare_law_reservation_covers_only_statutes_nb1() {
        // verify#182 NB-1: 조례 금지의 "법률에 따른 경우" 유보는 법령 가운데 법률(level<=1)만
        // 가리킨다 — 같은 함수의 `다른법률` 분기와 같은 위계 상한이다. 시행령(level 2)·
        // 시행규칙(level 3)은 법률이 아니므로 이 유보에 들지 않는다.
        let ord_law = mk_norm("PROH", &[], &["법률에따른"]);
        let mut statute = mk_norm("OBL", &[], &[]);
        statute.law = "N1".into();
        statute.law_name = "시험법".into();
        statute.level = 1;
        assert!(
            reserved_by_law(&statute, &ord_law),
            "법률 유보는 법률 상대를 보류해야 한다"
        );
        // 헌법(level 0)도 상위 국가규범이라 `다른법률` 분기와 같은 상한(level<=1)에 든다.
        let mut constitution = mk_norm("OBL", &[], &[]);
        constitution.law = "C0".into();
        constitution.level = 0;
        assert!(reserved_by_law(&constitution, &ord_law));
        for lv in [2i128, 3] {
            let mut lower = mk_norm("PERM", &[], &[]);
            lower.law = format!("L{lv}");
            lower.level = lv;
            assert!(
                !reserved_by_law(&lower, &ord_law),
                "법률 유보는 level {lv} 시행령·시행규칙을 보류하지 않는다"
            );
        }
        // 생산자 원자("법률 및 지침에 따른 경우" = 및(법률,지침에따른))도 같은 상한이다.
        let ord_law_guide = mk_norm("PROH", &[], &["및(법률,지침에따른)"]);
        assert!(reserved_by_law(&statute, &ord_law_guide));
        let mut decree = mk_norm("PERM", &[], &[]);
        decree.law = "D2".into();
        decree.level = 2;
        assert!(!reserved_by_law(&decree, &ord_law_guide));
        // 대조: "법령에 따른" 유보는 시행령·시행규칙도 보류한다(기존 동작 유지).
        let ord_statute = mk_norm("PROH", &[], &["법령에따른"]);
        assert!(reserved_by_law(&decree, &ord_statute));
        let mut rule3 = mk_norm("PERM", &[], &[]);
        rule3.law = "R3".into();
        rule3.level = 3;
        assert!(reserved_by_law(&rule3, &ord_statute));
        // NB-2 대조: 자치법규 표지(doc=ordin) 양성은 위계 1이어도 법률 유보에 들지 않는다.
        let mut ord_doc1 = mk_norm("PERM", &[], &[]);
        ord_doc1.law = "O4".into();
        ord_doc1.level = 1;
        ord_doc1.doc = "ordin".into();
        assert!(
            !reserved_by_law(&ord_doc1, &ord_law),
            "자치법규 표지 양성은 법률 유보에 들지 않는다"
        );
        // 음성: 국가법령 쪽 "법률에 따른" 유보는 하위 조례 상대를 보류하지 않는다.
        let mut nat_law_neg = mk_norm("PROH", &[], &["법률에따른"]);
        nat_law_neg.law = "N9".into();
        nat_law_neg.law_name = "시험법".into();
        nat_law_neg.level = 1;
        let mut ord_pos = mk_norm("PERM", &[], &[]);
        ord_pos.law = "O1".into();
        ord_pos.level = 5;
        assert!(
            !reserved_by_law(&ord_pos, &nat_law_neg),
            "국가법령의 유보는 조례 상대를 보류하지 않는다"
        );
        // 음성: 같은 위계의 "법률" 유보 상대 조례(level 5)는 보류하지 않는다.
        assert!(
            !reserved_by_law(&ord_pos, &ord_law),
            "조례 상대는 법률 유보에 들지 않는다"
        );
    }

    #[test]
    fn ordinance_reservation_low_level_ordin_and_decree_neg_controls_nb1_adv() {
        // verify#182 nb2 후속(검증 #38421 valid_nb low 2건): 이전 테스트가 pin 하지 못했던
        // 음성대조를 고정한다.
        let mut other_statute = mk_norm("PERM", &[], &[]);
        other_statute.law = "N1".into();
        other_statute.law_name = "다른 시험법".into();
        other_statute.level = 1;

        // (1) 시행령(level 2) 쪽 "법률에 따른 경우" 유보는 조례가 아니므로 타 법률(level 1)
        //     양성을 보류하지 않는다 — bare_act arm 의 is_ordinance(neg) 가드 pin.
        let mut decree_law_neg = mk_norm("PROH", &[], &["법률에따른"]);
        decree_law_neg.law = "D2".into();
        decree_law_neg.law_name = "시험법 시행령".into();
        decree_law_neg.level = 2;
        assert!(
            !reserved_by_law(&other_statute, &decree_law_neg),
            "시행령 쪽 법률 유보는 타 법률 상대를 보류하지 않는다"
        );
        // 대조: 같은 양성이라도 neg 가 조례(level 5)이면 법률 유보가 발화한다.
        let ord_law_neg = mk_norm("PROH", &[], &["법률에따른"]);
        assert!(
            reserved_by_law(&other_statute, &ord_law_neg),
            "조례 쪽 법률 유보는 타 법률 상대를 보류해야 한다"
        );

        // (2) 자치법규 표지(doc=ordin)가 붙은 level 1 neg 는 조례다 — 위계가 양성보다
        //     엄격히 더 높아야만(pos.level < neg.level) 보류한다.
        let mut ordin_lv1_statute_neg = mk_norm("PROH", &[], &["법령에따른"]);
        ordin_lv1_statute_neg.law = "O5".into();
        ordin_lv1_statute_neg.level = 1;
        ordin_lv1_statute_neg.doc = "ordin".into();
        for lv in [1i128, 2, 3] {
            let mut pos = mk_norm("PERM", &[], &[]);
            pos.law = format!("N{lv}");
            pos.level = lv;
            assert!(
                !reserved_by_law(&pos, &ordin_lv1_statute_neg),
                "ordin level 1 neg 는 level {lv} 양성을 보류하지 않는다"
            );
        }
        let mut ordin_lv1_act_neg = mk_norm("PROH", &[], &["법률에따른"]);
        ordin_lv1_act_neg.law = "O6".into();
        ordin_lv1_act_neg.level = 1;
        ordin_lv1_act_neg.doc = "ordin".into();
        assert!(
            !reserved_by_law(&other_statute, &ordin_lv1_act_neg),
            "ordin level 1 neg 는 같은 위계 level 1 양성을 보류하지 않는다"
        );
        // 대조: 같은 자치법규 표지 neg 가 level 2 이면 level 1 양성은 보류한다(1 < 2).
        let mut ordin_lv2_act_neg = mk_norm("PROH", &[], &["법률에따른"]);
        ordin_lv2_act_neg.law = "O7".into();
        ordin_lv2_act_neg.level = 2;
        ordin_lv2_act_neg.doc = "ordin".into();
        assert!(
            reserved_by_law(&other_statute, &ordin_lv2_act_neg),
            "ordin level 2 neg 는 level 1 양성을 보류해야 한다"
        );

        // (3) B10b: 괄호 없는 변형 원자 "법률및지침에따른" 도 general_reservation 을
        //     통과하고 bare_act 로 읽혀 법률 상한(level<=1)을 따른다.
        let ord_law_guide_plain = mk_norm("PROH", &[], &["법률및지침에따른"]);
        assert!(
            reserved_by_law(&other_statute, &ord_law_guide_plain),
            "법률및지침에따른 유보는 법률 상대를 보류해야 한다"
        );
        let mut decree = mk_norm("PERM", &[], &[]);
        decree.law = "D2".into();
        decree.level = 2;
        assert!(
            !reserved_by_law(&decree, &ord_law_guide_plain),
            "법률및지침에따른 유보는 시행령 상대를 보류하지 않는다"
        );
    }

    #[test]
    fn same_article_override_rejects_foreign_law_or_other_para() {
        // #558: 타법·타항을 가리키는 '불구하고'는 같은 조 다른 항을 해소하지 않는다
        let mut a = mk_norm("OBL", &[], &[]);
        a.law = "\"L1\"".into();
        a.law_name = "갑법".into();
        a.art = 10000;
        a.para = "1".into();
        a.para_num = 1;

        let mut b = mk_norm("PROH", &[], &[]);
        b.law = "\"L1\"".into();
        b.law_name = "갑법".into();
        b.art = 10000;
        b.para = "2".into();
        b.para_num = 2;
        b.overrides = vec!["「다른법」 제1조에도 불구하고".into()];
        assert_eq!(resolved_detail(&a, &b), None);

        b.overrides = vec!["제3항에도 불구하고".into()];
        assert_eq!(resolved_detail(&a, &b), None);

        b.overrides = vec!["제1항에도 불구하고".into()];
        assert_eq!(
            resolved_detail(&a, &b).map(|r| r.kind),
            Some(ResolvedKind::Override { spec_is_a: false })
        );

        b.overrides = vec!["전항에도 불구하고".into()];
        assert_eq!(
            resolved_detail(&a, &b).map(|r| r.kind),
            Some(ResolvedKind::Override { spec_is_a: false })
        );

        for non_stat in [
            "정관에도 불구하고",
            "약관에도 불구하고",
            "계약에도 불구하고",
            "단체협약에도 불구하고",
        ] {
            b.overrides = vec![non_stat.into()];
            assert_eq!(resolved_detail(&a, &b), None, "{non_stat}");
        }
        b.overrides = vec!["이 조에도 불구하고".into()];
        assert_eq!(
            resolved_detail(&a, &b).map(|r| r.kind),
            Some(ResolvedKind::Override { spec_is_a: false })
        );
    }

    #[test]
    fn override_deleg_and_fit_do_not_overresolve_unrelated_targets() {
        let mut a = mk_norm("OBL", &[], &[]);
        a.law = "\"L1\"".into();
        a.law_name = "시험법".into();
        a.level = 1;
        a.art = 10_000;
        a.overrides = vec!["제9조에도 불구하고".into()];
        a.refs = vec!["제9조".into(), "제5조".into()];

        let mut b5 = mk_norm("PROH", &[], &[]);
        b5.law = "\"L1\"".into();
        b5.law_name = "시험법".into();
        b5.level = 1;
        b5.art = 5000;
        assert_eq!(resolved_detail(&a, &b5), None);

        let mut b9 = mk_norm("PROH", &[], &[]);
        b9.law = "\"L1\"".into();
        b9.law_name = "시험법".into();
        b9.level = 1;
        b9.art = 9000;
        assert_eq!(
            resolved_detail(&a, &b9).map(|r| r.kind),
            Some(ResolvedKind::Override { spec_is_a: true })
        );
        b9.para_num = 2;
        a.overrides = vec!["제9조제1항에도 불구하고".into()];
        assert_eq!(resolved_detail(&a, &b9), None);

        let mut parent = mk_norm("PERM", &[], &[]);
        parent.law = "\"L1\"".into();
        parent.law_name = "시험법".into();
        parent.level = 1;
        parent.art = 3000;
        parent.para_num = 1;
        parent.deleg = vec!["위임:부령".into()];

        let mut rule = mk_norm("PROH", &[], &[]);
        rule.law = "\"L3\"".into();
        rule.law_name = "시험법 시행규칙".into();
        rule.level = 3;
        rule.art = 4000;
        rule.para_refs = vec!["법 제3조제2항".into()];
        assert_eq!(resolved_detail(&parent, &rule), None);

        rule.para_refs = vec!["법 제3조제1항".into()];
        assert_eq!(
            resolved_detail(&parent, &rule).map(|r| r.kind),
            Some(ResolvedKind::Deleg {
                pos_is_a: true,
                atom: "위임:부령".into()
            })
        );

        for bad_cond in ["이법원의결정에적합", "이법에적합하지아", "이법제5조에적합"]
        {
            assert!(
                !has_matching_fit_cond(&[(bad_cond.into(), false)], 1, "시험법"),
                "{bad_cond}"
            );
        }
        assert!(has_matching_fit_cond(
            &[("이법에적합".into(), false)],
            1,
            "시험법"
        ));
        assert!(!has_matching_fit_cond(
            &[("이법에적합".into(), false)],
            2,
            "시험법 시행령"
        ));
        assert!(has_matching_fit_cond(
            &[("이영에적합".into(), false)],
            2,
            "시험법 시행령"
        ));
        assert!(has_matching_fit_cond(
            &[("이법시행령에적합".into(), false)],
            2,
            "시험법 시행령"
        ));
    }

    #[test]
    fn covers_detail_checks_real_subsets_witnesses_and_multi_qual_intersection() {
        for (qa, qb) in [
            ("10일미만에", "30일미만에"),
            ("30퍼센트이하로", "50퍼센트이하로"),
            ("15일부터25일까지", "10일부터30일까지"),
            ("30일을초과하여", "10일을초과하여"),
        ] {
            let mut a = mk_norm("OBL", &[], &[]);
            a.qual = vec![qa.into()];
            let mut b = mk_norm("PROH", &[], &[]);
            b.qual = vec![qb.into()];
            let mut amb = 0;
            let (cov, wit) = covers_detail(&a, &b, &mut amb);
            assert!(cov && wit.is_none(), "{qa} vs {qb}");
        }

        {
            let mut a = mk_norm("OBL", &[], &[]);
            a.qual = vec!["10일을초과하여".into()];
            let mut b = mk_norm("PROH", &[], &[]);
            b.qual = vec!["30일을초과하여".into()];
            let mut amb = 0;
            let (cov, wit) = covers_detail(&a, &b, &mut amb);
            assert!(!cov);
            let w = wit.expect("valid witness for >10 vs >30");
            assert!(
                w.t > BigInt::from(10) && w.t <= BigInt::from(30),
                "t={}",
                w.t
            );
        }
        {
            let mut a = mk_norm("OBL", &[], &[]);
            a.qual = vec!["30일미만에".into()];
            let mut b = mk_norm("PROH", &[], &[]);
            b.qual = vec!["10일미만에".into()];
            let mut amb = 0;
            let (cov, wit) = covers_detail(&a, &b, &mut amb);
            assert!(!cov);
            let w = wit.expect("valid witness for <30 vs <10");
            assert!(
                w.t >= BigInt::from(10) && w.t < BigInt::from(30),
                "t={}",
                w.t
            );
        }

        for quals in [
            vec!["60일이내에", "9일이내에"],
            vec!["9일이내에", "60일이내에"],
        ] {
            let mut a = mk_norm("OBL", &[], &[]);
            a.qual = quals.iter().map(|s| (*s).into()).collect();
            let mut b = mk_norm("PROH", &[], &[]);
            b.qual = vec!["30일이내에".into()];
            let mut amb = 0;
            let (cov, wit) = covers_detail(&a, &b, &mut amb);
            assert!(cov && wit.is_none());
        }
        let mut witnesses = Vec::new();
        for quals in [
            vec!["60일이내에", "40일이내에"],
            vec!["40일이내에", "60일이내에"],
        ] {
            let mut a = mk_norm("OBL", &[], &[]);
            a.qual = quals.iter().map(|s| (*s).into()).collect();
            let mut b = mk_norm("PROH", &[], &[]);
            b.qual = vec!["30일이내에".into()];
            let mut amb = 0;
            let (cov, wit) = covers_detail(&a, &b, &mut amb);
            assert!(!cov);
            let w = wit.expect("witness in [0, 40] \\ [0, 30]");
            assert!(
                w.t > BigInt::from(30) && w.t <= BigInt::from(40),
                "t={}",
                w.t
            );
            witnesses.push((w.t, w.pos, w.wa, w.wb));
        }
        assert_eq!(witnesses[0], witnesses[1]);
    }

    #[test]
    fn law_name_middle_dot_variants_match_in_ref_points_to_and_cited_parent_arts() {
        // #633: 법령명의 가운뎃점 변이(ㆍ U+318D vs · U+00B7)가 서로 일치해야 한다
        let refs = vec!["「초ㆍ중등교육법」 제10조".to_string()];
        assert!(ref_points_to(&refs, 10000, "초·중등교육법", false));
        assert!(cited_parent_arts(&refs, "초·중등교육법").contains(&10000));

        let refs2 = vec!["「초·중등교육법」 제12조".to_string()];
        assert!(ref_points_to(&refs2, 12000, "초ㆍ중등교육법", false));
        assert!(cited_parent_arts(&refs2, "초ㆍ중등교육법").contains(&12000));
    }

    fn norm_record() -> Value {
        serde_json::json!({
            "law": "L1", "law_name": "시험법", "level": 1, "fam": "시험법",
            "art": 5000, "para": 1, "item": 0, "sent": 0, "role": "main",
            "subj": "장관", "act": "공탁", "obj_raw": "보상금", "qual": [],
            "text": "장관은 보상금을 공탁한다.", "readings": 1, "idx": 0,
            "mod": "OBL", "conds": [["조건", false], ["예외조건", true]],
            "deleg": ["위임:대통령령"], "overrides": [], "excs": [],
            "refs": [], "art_refs": [], "para_refs": []
        })
    }

    #[test]
    fn norm_new_accepts_bool_conds_known_deleg_and_absent_doc_23() {
        // INV-10 양성: bool 부정 표시와 생산자 위임 종류 8종은 그대로 통과한다 (#23)
        let n = Norm::new(norm_record());
        assert_eq!(
            n.conds,
            vec![("조건".to_string(), false), ("예외조건".to_string(), true)]
        );
        assert_eq!(n.deleg, vec!["위임:대통령령".to_string()]);
        assert_eq!(n.doc, "");
        for kind in [
            "대통령령",
            "총리령",
            "부령",
            "고시",
            "훈령",
            "예규",
            "지침",
            "조례",
        ] {
            let mut v = norm_record();
            v["deleg"] = serde_json::json!([format!("위임:{kind}")]);
            assert_eq!(Norm::new(v).deleg.len(), 1, "{kind}");
        }
        // doc·obj_raw 의 부재·null·빈 값은 모두 없음으로 통일한다 (#23)
        for absent in [None, Some(Value::Null), Some(Value::String(String::new()))] {
            let mut v = norm_record();
            match &absent {
                None => {
                    v.as_object_mut().unwrap().remove("obj_raw");
                }
                Some(x) => {
                    v["obj_raw"] = x.clone();
                    v["doc"] = x.clone();
                }
            }
            let n = Norm::new(v);
            assert_eq!(n.obj_raw, None, "{absent:?}");
            assert_eq!(n.doc, "", "{absent:?}");
        }
        let mut v = norm_record();
        v["doc"] = serde_json::json!("prec");
        assert_eq!(Norm::new(v).doc, "prec");
    }

    #[test]
    fn norm_new_rejects_non_bool_conds_negation_23() {
        // INV-10 음성: "false"·1·[] 가 부정/긍정으로 접히면 조건 극성이 뒤집힌다 (#23)
        for bad in [
            serde_json::json!("false"),
            serde_json::json!(1),
            serde_json::json!(0),
            serde_json::json!([]),
            Value::Null,
        ] {
            let mut v = norm_record();
            v["conds"] = serde_json::json!([["조건", bad]]);
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Norm::new(v)));
            assert!(r.is_err(), "conds 부정 표시 {bad} 를 받아들였다");
        }
    }

    #[test]
    fn norm_new_rejects_unknown_deleg_atoms_23() {
        // INV-10 음성: 형식·종류가 어긋난 위임 원자는 해소 경로에서 침묵 무효가 되면 안 된다 (#23)
        for bad in [
            "위임:대통령령:추가",
            "위임:규칙",
            "위임:시행령",
            "위임:",
            "대통령령",
            "위임:부령 ",
            "",
        ] {
            let mut v = norm_record();
            v["deleg"] = serde_json::json!([bad]);
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Norm::new(v)));
            assert!(r.is_err(), "위임 원자 {bad:?} 를 받아들였다");
        }
    }
    #[test]
    fn norm_new_rejects_non_string_doc_obj_raw_and_non_array_deleg_23() {
        // INV-10 음성: doc·obj_raw 비문자열과 deleg 비배열/비문자열 원소도
        // 없음·빈 목록으로 접지 않고 드러낸다 (#23 적대 리뷰 nb-1·nb-2)
        for (key, bad) in [
            ("doc", serde_json::json!(0)),
            ("doc", serde_json::json!(false)),
            ("doc", serde_json::json!([])),
            ("obj_raw", serde_json::json!(0)),
            ("obj_raw", serde_json::json!(false)),
            ("obj_raw", serde_json::json!({})),
            ("deleg", Value::Null),
            ("deleg", serde_json::json!("위임:부령")),
            ("deleg", serde_json::json!([null])),
            ("deleg", serde_json::json!([1])),
        ] {
            let mut v = norm_record();
            v[key] = bad.clone();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Norm::new(v)));
            assert!(r.is_err(), "{key} 값 {bad} 를 받아들였다");
        }
    }
}

#[cfg(test)]
mod tests_903 {
    use super::*;

    #[test]
    fn issue_903_norm_time_flag_tokens() {
        let key = "KLAW_NORM_TIME_TEST_903";
        for off in ["0", "false", "off", "disabled", ""] {
            std::env::set_var(key, off);
            assert!(!env_flag(key, true) || off.is_empty(), "{off}");
        }
        std::env::set_var(key, "TRUE");
        assert!(env_flag(key, false));
        std::env::remove_var(key);
    }
}
