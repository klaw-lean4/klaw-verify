//! 법제처(`expc`)·중앙부처(`*CgmExpc`) 유권해석 ↔ 현행 행정규칙(`admrul`) 충돌 교차 검증기 (M2-S4, `klaw-verify#4`).
//!
//! - 권위 결론 섹션(`<회답>`, 보충적으로 `<회답>`이 적법·유효 결론이 아닐 때의 `<이유>`)만 검사하며,
//!   질의자의 질문인 `<질의요지>`와 단순 참조 조문인 `<관련법령>`은 결함 방출 대상에서 완전히 격리한다 (`INV-05`).
//! - 비국소 `Checker` 조회를 `ExpcWitness` (`(id, name, base_date, prom_date, kind, doc, old_version)` 7필드 + 조문·범위 프로브)로
//!   추적해 행정규칙의 공포·발령일(`prom_date`), 전부개정·제정일(`base_date`), 종류(`kind`), 문서군(`doc`), 조문 본문·개정일 변경 시
//!   과소 무효화 0을 보장한다 (`INV-04`, `INV-06`, `INV-07`).

use crate::py::*;
use crate::{
    basename, char_bytes, ci_of, detc_addenda_rx, detc_art_rx, detc_elem_text, detc_gu_rx,
    detc_mask, detc_old_rx, detc_partial_rx, detc_phrases, detc_qual_rx, detc_rel_head_rx,
    detc_same_law_before, detc_sub_gone, detc_take_mok, detc_unit_rx, frx, obj,
    parse_detc_subunits, phrase_key, rx, s, ymd, Art, Checker, Law, MAX_XML_INPUT_BYTES, Obj, R,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

macro_rules! expc_re_static {
    ($(#[$meta:meta])* $name:ident, $pat:expr) => {
        $(#[$meta])*
        fn $name() -> &'static Regex {
            static R: OnceLock<Regex> = OnceLock::new();
            R.get_or_init(|| rx($pat))
        }
    };
}

/// `ExpcWitness` 가 `byname` 조회에서 바인딩하는 행정규칙 정체성·시효 튜플:
/// `(law_id, law_name, base_date, prom_date, kind, doc, old_version)`.
/// 행정규칙(`klaw-xml` `AdmRulService`)은 `effective` 가 비고 `prom_date` 가 판본·발령일을 가르므로
/// `prom_date` 와 연혁본 여부(`old_version`)를 반드시 증인에 포함한다 (`#2`, `INV-04`, `INV-07`).
pub type ExpcBynameHit = (String, String, String, String, String, Option<String>, bool);

/// 유권해석(`expc_file`) 1건이 전역 `Checker` 에서 조회한 비국소 증인 (`INV-07`).
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ExpcWitness {
    pub byname_probes: Vec<(String, Option<ExpcBynameHit>)>,
    pub art_probes: Vec<(String, Code, Option<Vec<Art>>)>,
    pub range_probes: Vec<(String, Code, Code, Vec<Code>)>,
}

impl ExpcWitness {
    pub fn is_valid(&self, ck: &Checker) -> bool {
        for (nm, exp) in &self.byname_probes {
            let cur = ck.byname.get(nm).and_then(|&li| {
                let l = &ck.laws[li];
                if ck.byid.get(&l.id) != Some(&li) {
                    return None;
                }
                Some((
                    l.id.clone(),
                    l.name.clone(),
                    l.base_date.clone(),
                    l.prom_date.clone(),
                    l.kind.clone(),
                    l.doc.clone(),
                    l.old_version,
                ))
            });
            if ck.byname.contains_key(nm) && cur.is_none() {
                return false;
            }
            if &cur != exp {
                return false;
            }
        }
        for (lid, code, exp_arts) in &self.art_probes {
            let cur_arts = ck.idx(lid).and_then(|m| m.get(code));
            if cur_arts != exp_arts.as_ref() {
                return false;
            }
        }
        for (lid, lo, hi, exp_mids) in &self.range_probes {
            let mut cur_mids: Vec<Code> = ck
                .idx(lid)
                .map(|idx| {
                    idx.iter()
                        .filter(|(c, arts)| *c > lo && *c < hi && arts.iter().any(|a| !a.deleted))
                        .map(|(c, _)| c.clone())
                        .collect()
                })
                .unwrap_or_default();
            cur_mids.sort();
            if &cur_mids != exp_mids {
                return false;
            }
        }
        true
    }
}

#[derive(Default)]
struct ExpcWitnessAcc {
    byname_probes: BTreeMap<String, Option<ExpcBynameHit>>,
    art_probes: BTreeMap<(String, Code), Option<Vec<Art>>>,
    range_probes: BTreeMap<(String, Code, Code), Vec<Code>>,
    ambiguous_dup_id: bool,
}

impl ExpcWitnessAcc {
    fn probe_byname(&mut self, ck: &Checker, nm: &str) -> Option<usize> {
        let res = ck.byname.get(nm).copied();
        if !self.byname_probes.contains_key(nm) {
            let val = res.map(|li| {
                let l = &ck.laws[li];
                if ck.byid.get(&l.id) != Some(&li) {
                    self.ambiguous_dup_id = true;
                }
                (
                    l.id.clone(),
                    l.name.clone(),
                    l.base_date.clone(),
                    l.prom_date.clone(),
                    l.kind.clone(),
                    l.doc.clone(),
                    l.old_version,
                )
            });
            self.byname_probes.insert(nm.to_string(), val);
        }
        res
    }

    fn probe_arts<'a>(&mut self, ck: &'a Checker, lid: &str, code: &Code) -> Option<&'a Vec<Art>> {
        let res = ck.idx(lid).and_then(|m| m.get(code));
        let key = (lid.to_string(), code.clone());
        self.art_probes.entry(key).or_insert_with(|| res.cloned());
        res
    }

    fn probe_range_mids(&mut self, ck: &Checker, lid: &str, lo: &Code, hi: &Code) -> Vec<Code> {
        let mut mids: Vec<Code> = ck
            .idx(lid)
            .map(|idx| {
                idx.iter()
                    .filter(|(c, arts)| *c > lo && *c < hi && arts.iter().any(|a| !a.deleted))
                    .map(|(c, _)| c.clone())
                    .collect()
            })
            .unwrap_or_default();
        mids.sort();
        let key = (lid.to_string(), lo.clone(), hi.clone());
        self.range_probes.entry(key).or_insert_with(|| mids.clone());
        mids
    }

    fn finish(self) -> Option<ExpcWitness> {
        if self.ambiguous_dup_id {
            return None;
        }
        Some(ExpcWitness {
            byname_probes: self.byname_probes.into_iter().collect(),
            art_probes: self
                .art_probes
                .into_iter()
                .map(|((lid, c), a)| (lid, c, a))
                .collect(),
            range_probes: self
                .range_probes
                .into_iter()
                .map(|((lid, lo, hi), m)| (lid, lo, hi, m))
                .collect(),
        })
    }
}

/// 유권해석↔행정규칙 교차 검증 대상인 행정규칙(`admrul`·훈령·예규·고시·지침·공고 등)인지 판별한다.
/// 헌법·법률·조약·대통령령·총리령·부령·조례·지방자치단체규칙은 대상에서 제외한다.
pub(crate) fn is_admin_rule_law(l: &Law) -> bool {
    if l.old_version {
        return false;
    }
    if matches!(
        l.doc.as_deref(),
        Some("eflaw" | "eflaw_current" | "law" | "ordin" | "trty")
    ) {
        return false;
    }
    let k = l.kind.trim();
    if matches!(
        k,
        "헌법"
            | "법률"
            | "조약"
            | "대통령령"
            | "총리령"
            | "조례"
            | "지방자치단체규칙"
            | "교육규칙"
            | "대법원규칙"
            | "헌법재판소규칙"
            | "중앙선거관리위원회규칙"
            | "국회규칙"
            | "감사원규칙"
    ) || k.ends_with("부령")
        || k.ends_with("조례")
    {
        return false;
    }
    if matches!(
        l.doc.as_deref(),
        Some("admrul" | "school" | "public" | "pi")
    ) {
        return true;
    }
    let nm = norm(&l.name);
    if !k.is_empty() {
        if [
            "훈령", "예규", "고시", "지침", "공고", "세칙", "준칙", "요령", "요강", "내규", "지시",
        ]
        .iter()
        .any(|w| k.contains(w))
        {
            return true;
        }
        if k == "규정" && !nm.ends_with("시행령") && !nm.ends_with("시행규칙") {
            return true;
        }
        return false;
    }
    if nm.is_empty()
        || nm == "헌법"
        || nm.ends_with("법")
        || nm.ends_with("법률")
        || nm.ends_with("조약")
        || nm.ends_with("협약")
        || nm.ends_with("협정")
        || nm.ends_with("시행령")
        || nm.ends_with("시행규칙")
        || nm.ends_with("조례")
        || nm.ends_with("령")
    {
        return false;
    }
    [
        "고시", "훈령", "예규", "지침", "공고", "세칙", "준칙", "요령", "요강", "내규", "규정",
        "기준",
    ]
    .iter()
    .any(|suf| nm.ends_with(suf))
}

expc_re_static!(expc_html_br_rx, r"(?i)<\s*/?\s*(?:br|p|div|li)\s*/?\s*>");
expc_re_static!(
    expc_item_split_rx,
    r"(?m)(?:^|\n)\s*(\[\d+\]|\[[가-하]\]|\d+\.\s|[가-하]\.\s)|\.\s+(\d+\.\s|\[\d+\]\s*|\[[가-하]\]\s*|[가-하]\.\s)"
);
expc_re_static!(expc_date_dot_before_rx, r"(?:\d{4}|\d{4}\.\s*\d{1,2})\z");

/// 문장 분리: 날짜(`1999. 1. 29.`) 마침표나 단순 이유 나열(`위임범위를 벗어나고, 상위법령에 위반되어`)에서는
/// 문장을 자르지 않고, 종결어미(`다.`·`요.`·`음.`·`임.`) 및 대조·완결 서술절 경계에서만 분리한다.
fn expc_sent_split_rx() -> &'static fancy_regex::Regex {
    static R: OnceLock<fancy_regex::Regex> = OnceLock::new();
    R.get_or_init(|| {
        frx(r"(?<=[다요음임])\.(?=\s|\z)|;|\n|(?:(?<=아니하나|아니하지만|않으나|않지만|적법하나|적법하지만|유효하나|유효하지만|가능하나|가능하지만|있으나|있지만|없고|없으며|무효이고|무효이며|위반되고|위반되며|위배되고|위배되며)\s*,?\s+(?=(?:「|(?:같은|동|위|해당|이\s*사안의|이\s*사건)\s*(?:고시|훈령|예규|지침|공고|규정|기준|요령|세칙|준칙)|이\s*(?:고시|훈령|예규|지침|공고|규정|기준|요령|세칙|준칙)|같은\s*(?:조|항|호)|제\s*\d+\s*(?:항|호|조(?:의\s*\d+)?)|반면|그러나|한편)))")
    })
}

fn expc_split_sents(text: &str) -> Vec<String> {
    let cleaned = expc_html_br_rx().replace_all(text, "\n").into_owned();
    let mut blocks = Vec::new();
    let mut last = 0usize;
    for cap in expc_item_split_rx().captures_iter(&cleaned) {
        let m0 = cap.get(0).unwrap().start();
        let mk = cap.get(1).or_else(|| cap.get(2)).unwrap();
        let m1 = mk.start();
        if mk
            .as_str()
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
            && expc_date_dot_before_rx().is_match(&cleaned[..m0])
        {
            continue;
        }
        if m0 > last {
            blocks.push(&cleaned[last..m0]);
        }
        last = m1;
    }
    blocks.push(&cleaned[last..]);
    let mut out = Vec::new();
    for blk in blocks {
        let mut s_last = 0usize;
        let mut pos = 0usize;
        while pos <= blk.len() {
            match expc_sent_split_rx().find_from_pos(blk, pos) {
                Ok(Some(m)) => {
                    let piece = strip(&blk[s_last..m.start()]);
                    if !piece.is_empty() {
                        out.push(piece.to_string());
                    }
                    s_last = m.end();
                    pos = if m.end() > pos {
                        m.end()
                    } else if pos < blk.len() {
                        pos + blk[pos..].chars().next().unwrap().len_utf8()
                    } else {
                        break;
                    };
                }
                _ => break,
            }
        }
        let tail = strip(&blk[s_last..]);
        if !tail.is_empty() {
            out.push(tail.to_string());
        }
    }
    out
}

// 부정·유효 결론, 질의자 주장·소수 견해 소개, 가정적·합헌적 한정해석 문장 격리 (`INV-05`).
expc_re_static!(
    expc_neg_conflict_rx,
    r"\([^()\n]{0,20}소극[^()\n]{0,20}\)|(?:위반|위배|저촉|배치|반(?:하|한|함)|어긋(?:나|난|났|날)|상충|충돌|일탈|벗어(?:나|난|났|날)|초과)[^.?!;\n]{0,24}?(?:되지|하지)\s*(?:아니|않)|(?:벗어나지|일탈하지|위반하지|위배하지|저촉되지|배치되지|상충되지)\s*(?:아니|않)|(?:위반|위배|저촉|배치|상충|일탈|벗어(?:나|난|났|날)|초과|무효|효력이\s*없)[^.?!;\n]{0,28}?(?:다고|라고|이라|라|로|으로|것으로)\s*(?:볼|할|보기는?|단정할|인정할|판단할)\s*수(?:는|도)?\s*없|(?:위반|위배|저촉|일탈|벗어(?:나|난|났|날)|무효|효력이\s*없)[^.?!;\n]{0,20}?(?:다고|라고|이라|라|로|으로|것으로)\s*보기(?:는|도)?\s*어렵|(?:위반|위배|저촉|무효)(?:이|가|은|는|라고는?|라는\s*것은|인\s*것은|된다고는?)\s*아니|(?:무효|효력이\s*없)(?:이다|다|라|라고|로|다고|습니다|입니다)?\s*할\s*것(?:은|이|도)\s*아니|효력이\s*없는\s*것(?:은|이|도)\s*아니|(?:질의자|청구인|민원인|신청인)(?:는|은|가|이)?[^.?!;\n]{0,90}?(?:주장|의견)|(?:라는|다는|하다는|없다는|무효라는|위반된다는|벗어난다는)\s*(?:의견|주장|견해)(?:이|가|도)?\s*(?:있을\s*수\s*있으나|있으나|있지만|있더라도|은\s*타당하지|은\s*이유\s*없|을\s*전제로)|주장(?:하나|하지만|은\s*타당하지|은\s*이유\s*없)|(?:만일|만약)\s*[^.?!;\n]{0,90}?(?:한다면|본다면)|(?:해석한다면|해석하게\s*되면|본다면|보게\s*되면)[^.?!;\n]{0,60}?(?:위반|위배|저촉|벗어(?:나|난|났|날)|무효)|위반될\s*(?:소지|우려|염려)가\s*있(?:으므로|어)[^.?!;\n]{0,55}?해석하|(?:법규명령으로서의\s*효력이\s*없|대외적(?:인)?\s*구속력이\s*없|(?:행정규칙|내부\s*(?:기준|지침|준칙))에\s*불과(?:하|한|함))(?:으나|지만|나|더라도|다고\s*하더라도)|없는\s*것이\s*원칙이나"
);

// `<회답>` 전체가 행정규칙의 적법·유효·적용 가능을 긍정하는 결론인지 판별한다 (`INV-05`).
// 대상 규칙의 효력과 무관한 일반 긍정(`재신청이 가능합니다`, `타당합니다`)은 `<이유>` 폴백을
// 억제하지 않는다. 효력·적용에 묶인 결론(위반 아님·적법·유효·효력 있음·적용/제한/거부/부과/처분 가능)만 인정한다.
// 종결 어미 집합은 긍정·부정 가드가 대칭으로 공유한다: `(볼|할|단정할|인정할|판단할) 수 없`,
// `(단정|인정|판단)(하기|할) 어렵/곤란/힘들·힘듭`, `보기(는|도)? 어렵/곤란/힘들·힘듭`.
// 한쪽에만 어미를 추가하면 반대 방향 오인(미탐/오탐)이 재발하므로 양쪽을 함께 넓힌다 (`INV-05`, `INV-10`).
expc_re_static!(
    expc_hoedap_affirm_valid_rx,
    r"(?:(?:위반|위배|저촉|배치)되지|(?:위반|위배)(?:하지|치))\s*(?:아니합|아니한|아니하(?:므로|여|고|며|였)|아니라고|않습|않는|않(?:으므로|아|고|며|았|음))|(?:무효|위법|불법|위반|위배|저촉)(?:이|가|은|는|이라\s*할\s*것(?:은|이)|라\s*할\s*것(?:은|이))?\s*(?:아닙니다|아니다|아니라\s*할\s*것|아니라고|아닌\s*것으로\s*(?:보입니다|판단됩니다|보인다|판단된다|인정됩니다|인정된다|사료됩니다|사료된다))|효력이\s*없는\s*것(?:은|이|도)\s*(?:아닙니다|아니다)|(?:벗어난다고|벗어났다고|일탈하였다고|일탈했다고|무효라고|위법(?:하다고|이라고)|불법(?:이라고|하다고)|효력이\s*없다고|위반된다고|위반하였다고|위배된다고|저촉된다고)\s*(?:(?:볼|할|보기는?|단정할|인정할|판단할)\s*수(?:는|도)?\s*없|(?:단정|인정|판단)(?:하기|할)\s*(?:어렵|곤란|힘[들듭])|보기(?:는|도)?\s*(?:어렵|곤란|힘[들듭]))|(?:적법|유효)(?:합니다|하다|한\s*것으로\s*(?:보입니다|판단됩니다|보인다|판단된다|인정됩니다|인정된다|사료됩니다|사료된다))|효력이\s*있(?:습니다|다|는\s*것으로\s*(?:보입니다|판단됩니다|보인다|판단된다|인정됩니다|인정된다|사료됩니다|사료된다))|(?:적용|제한|거부|부과|처분)(?:됩니다|된다|할\s*수\s*있는\s*것으로\s*(?:보입니다|판단됩니다|보인다|판단된다|인정됩니다|인정된다|사료됩니다|사료된다)|되는\s*것으로\s*(?:보입니다|판단됩니다|보인다|판단된다|인정됩니다|인정된다|사료됩니다|사료된다)|할\s*수\s*있(?:습니다|다)|(?:이|가)?\s*가능(?:합니다|하다))|(?:위법|불법)하지\s*(?:않(?:습니다|다|은\s*것으로\s*(?:보입니다|판단됩니다|보인다|판단된다|인정됩니다|인정된다|사료됩니다|사료된다)|은)|아니(?:합니다|하다))"
);
expc_re_static!(
    expc_hoedap_neg_valid_guard_rx,
    r"(?:적법|유효|가능|타당)한\s*것(?:은|이|도)\s*아니|(?:적법|유효|가능)(?:하다고|하다)\s*(?:(?:볼|할|보기는?|단정할|인정할|판단할)\s*수(?:는|도)?\s*없|(?:단정|인정|판단)(?:하기|할)\s*(?:어렵|곤란|힘[들듭])|보기(?:는|도)?\s*(?:어렵|곤란|힘[들듭])|할\s*것(?:은|이|도)\s*아니)|(?:적법|유효)한\s*것으로\s*(?:보인다고|판단된다고|사료된다고|인정된다고|보인다|판단된다|인정된다|사료된다)\s*(?:(?:볼|할|보기는?|단정할|인정할|판단할)\s*수(?:는|도)?\s*없|(?:단정|인정|판단)(?:하기|할)\s*(?:어렵|곤란|힘[들듭])|보기(?:는|도)?\s*(?:어렵|곤란|힘[들듭])|할\s*것(?:은|이|도)\s*아니)|효력이\s*있(?:는\s*것(?:은|이|도)\s*아니|는\s*것으로\s*(?:보인다고|판단된다고|사료된다고|인정된다고|보인다|판단된다|인정된다|사료된다)\s*(?:(?:볼|할|보기는?|단정할|인정할|판단할)\s*수(?:는|도)?\s*없|(?:단정|인정|판단)(?:하기|할)\s*(?:어렵|곤란|힘[들듭])|보기(?:는|도)?\s*(?:어렵|곤란|힘[들듭])|할\s*것(?:은|이|도)\s*아니)|(?:다고|다)\s*(?:(?:볼|할|보기는?|단정할|인정할|판단할)\s*수(?:는|도)?\s*없|(?:단정|인정|판단)(?:하기|할)\s*(?:어렵|곤란|힘[들듭])|보기(?:는|도)?\s*(?:어렵|곤란|힘[들듭])|할\s*것(?:은|이|도)\s*아니))|할\s*수\s*있(?:는\s*것(?:은|이|도)\s*아니|는\s*것으로\s*(?:보인다고|판단된다고|사료된다고|인정된다고|보인다|판단된다|인정된다|사료된다)\s*(?:(?:볼|할|보기는?|단정할|인정할|판단할)\s*수(?:는|도)?\s*없|(?:단정|인정|판단)(?:하기|할)\s*(?:어렵|곤란|힘[들듭])|보기(?:는|도)?\s*(?:어렵|곤란|힘[들듭])|할\s*것(?:은|이|도)\s*아니)|(?:다고|다)\s*(?:(?:볼|할|보기는?|단정할|인정할|판단할)\s*수(?:는|도)?\s*없|(?:단정|인정|판단)(?:하기|할)\s*(?:어렵|곤란|힘[들듭])|보기(?:는|도)?\s*(?:어렵|곤란|힘[들듭])|할\s*것(?:은|이|도)\s*아니))|(?:적용|제한|거부|부과|처분)(?:되는\s*것(?:은|이|도)\s*아니|되는\s*것으로\s*(?:보인다고|판단된다고|사료된다고|인정된다고|보인다|판단된다|인정된다|사료된다)\s*(?:(?:볼|할|보기는?|단정할|인정할|판단할)\s*수(?:는|도)?\s*없|(?:단정|인정|판단)(?:하기|할)\s*(?:어렵|곤란|힘[들듭])|보기(?:는|도)?\s*(?:어렵|곤란|힘[들듭])|할\s*것(?:은|이|도)\s*아니)|(?:된다고|된다)\s*(?:(?:볼|할|보기는?|단정할|인정할|판단할)\s*수(?:는|도)?\s*없|(?:단정|인정|판단)(?:하기|할)\s*(?:어렵|곤란|힘[들듭])|보기(?:는|도)?\s*(?:어렵|곤란|힘[들듭])|할\s*것(?:은|이|도)\s*아니))|(?:(?:위반|위배|저촉|배치)되지|(?:위반|위배)(?:하지|치))\s*(?:아니하고|아니한다고|아니한|아니하|아니라고|않는다고|않은|않는|않)(?:다고|다)?(?:\s*것으로\s*(?:보인다고|판단된다고|사료된다고|인정된다고))?\s*(?:(?:볼|할|보기는?|단정할|인정할|판단할)\s*수(?:는|도)?\s*없|(?:단정|인정|판단)(?:하기|할)\s*(?:어렵|곤란|힘[들듭])|보기(?:는|도)?\s*(?:어렵|곤란|힘[들듭]))|(?:위법|불법)하지\s*(?:않(?:는다고|다고|다|은)?|아니(?:하다고|하다|한)?)(?:\s*것으로\s*(?:보인다고|판단된다고|사료된다고|인정된다고))?\s*(?:(?:볼|할|보기는?|단정할|인정할|판단할)\s*수(?:는|도)?\s*없|(?:단정|인정|판단)(?:하기|할)\s*(?:어렵|곤란|힘[들듭])|보기(?:는|도)?\s*(?:어렵|곤란|힘[들듭]))|(?:무효|위법|불법|위반|위배|저촉)(?:이|가|은|는)?\s*(?:아니(?:라고|라\s*할\s*것|다|다고|하다고)|아닌\s*것으로\s*(?:보인다고|판단된다고|사료된다고|인정된다고))\s*(?:(?:볼|할|보기는?|단정할|인정할|판단할)\s*수(?:는|도)?\s*없|(?:단정|인정|판단)(?:하기|할)\s*(?:어렵|곤란|힘[들듭])|보기(?:는|도)?\s*(?:어렵|곤란|힘[들듭])|할\s*것(?:은|이|도)\s*아니)"
);

fn expc_hoedap_is_affirm_valid(hoedap: &str) -> bool {
    let sents = expc_split_sents(hoedap);
    if sents.is_empty() {
        return false;
    }
    sents
        .iter()
        .all(|s| expc_ruling_of(s, ExpcSec::Hoedap).is_none())
        && sents.iter().any(|s| {
            expc_hoedap_affirm_valid_rx().is_match(s)
                && !expc_hoedap_neg_valid_guard_rx().is_match(s)
        })
}

expc_re_static!(
    expc_deleg_exceed_cue_rx,
    r"(?:위임\s*(?:범위|한계)를\s*(?:벗어(?:나|난|났|날)|일탈|초과)|위임된\s*범위를\s*(?:벗어(?:나|난|났|날)|일탈|초과)|위임한\s*(?:범위|한계)를\s*(?:벗어(?:나|난|났|날)|일탈|초과)|(?:법령|법률|모법|상위\s*법령|상위법|시행령|시행규칙)의\s*위임(?:이|도)?\s*없이|위임\s*근거(?:가|도)?\s*없이|(?:법령|법률)상\s*근거(?:가|도)?\s*없이)"
);

expc_re_static!(
    expc_superior_violation_cue_rx,
    r"(?:(?:(?:상위\s*법령|상위법|모법|법률|법령|시행령|시행규칙|대통령령|총리령|부령|법률유보(?:의?\s*원칙)?|조세법률주의|죄형법정주의|법」|시행령」|시행규칙」)(?:\s*제\s*\d+\s*조(?:의\s*\d+)?(?:\s*제\s*\d+\s*항)?(?:\s*제\s*\d+\s*호(?:의\s*\d+)?)?)?|(?:^|\s|[,()])법\s*제\s*\d+\s*조(?:의\s*\d+)?(?:\s*제\s*\d+\s*항)?(?:\s*제\s*\d+\s*호(?:의\s*\d+)?)?)(?:에|\s*규정에|\s*취지에|\s*목적에)\s*(?:위반|위배|저촉|배치|반(?:하|한|함)|어긋(?:나|난|났|날))|(?:상위\s*법령|상위법|모법|법률|법령|시행령|시행규칙|법」|시행령」|시행규칙」)(?:\s*제\s*\d+\s*조(?:의\s*\d+)?(?:\s*제\s*\d+\s*항)?)?(?:과|와)\s*(?:상충|충돌|모순|배치))"
);

expc_re_static!(
    expc_no_binding_cue_rx,
    r"(?:법규명령으로서의\s*효력이\s*없|대외적(?:인)?\s*구속력이\s*없|(?:행정규칙|내부\s*(?:기준|지침|준칙)|업무처리\s*(?:지침|기준))에\s*불과(?:하|한|함))"
);

fn expc_conflict_conclusion_rx() -> &'static fancy_regex::Regex {
    static R: OnceLock<fancy_regex::Regex> = OnceLock::new();
    R.get_or_init(|| {
        frx(r"(?:무효(?:입니다|이다|다|라\s*할\s*것(?:입니다|이다)|라고\s*(?:봅니다|본다|보입니다|보인다|판단됩니다|판단된다|인정됩니다|인정된다|사료됩니다|사료된다|할\s*것입니다|할\s*것이다|보아야\s*합니다|보아야\s*한다)|로\s*보아야\s*(?:합니다|한다)|인\s*것으로\s*(?:판단됩니다|판단된다|보입니다|보인다|인정됩니다|인정된다|사료됩니다|사료된다)|임을\s*면할\s*수\s*없(?:습니다|다)|이고|이며|이므로|이어서)|(?:그\s*|법규명령으로서의\s*|대외적(?:인)?\s*구속력(?:이|\s*있는)?\s*)?효력이\s*없(?:습니다|다|다\s*할\s*것(?:입니다|이다)|다고\s*(?:봅니다|본다|보입니다|보인다|판단됩니다|판단된다|인정됩니다|인정된다|사료됩니다|사료된다|할\s*것입니다|할\s*것이다|보아야\s*합니다|보아야\s*한다)|는\s*것으로\s*(?:판단됩니다|판단된다|보입니다|보인다|인정됩니다|인정된다|사료됩니다|사료된다)|고|으며|으므로|어서|으나|지만)|대외적(?:인)?\s*구속력이\s*없(?:습니다|다|다\s*할\s*것(?:입니다|이다)|다고\s*(?:봅니다|본다|보입니다|보인다|판단됩니다|판단된다|인정됩니다|인정된다|사료됩니다|사료된다|할\s*것)|는\s*것으로\s*(?:판단됩니다|판단된다|보입니다|보인다|인정됩니다|인정된다|사료됩니다|사료된다)|고|으며|으므로|어서|으나|지만)|(?:적용|제한|거부|불허|부과|강제|배제|축소|침해|박탈)할\s*수(?:는|도)?\s*없(?:습니다|다|다\s*할\s*것(?:입니다|이다)|고|으며|으므로|다고\s*(?:봅니다|본다|보입니다|보인다|판단됩니다|판단된다|인정됩니다|인정된다|사료됩니다|사료된다|할\s*것)|는\s*것으로\s*(?:판단됩니다|판단된다|보입니다|보인다|인정됩니다|인정된다|사료됩니다|사료된다)|으나|지만)|적용되지\s*(?:아니합|않습|아니한|않는)(?:니다|다)|따를\s*수(?:는|도)?\s*없(?:습니다|다|다고\s*(?:봅니다|본다|보입니다|보인다|판단됩니다|판단된다|인정됩니다|인정된다|사료됩니다|사료된다|할\s*것)|는\s*것으로\s*(?:판단됩니다|판단된다|보입니다|보인다|인정됩니다|인정된다|사료됩니다|사료된다))|(?:위반|위배|저촉|배치|상충)(?:됩니다|된다|된다고\s*(?:봅니다|본다|보입니다|보인다|판단됩니다|판단된다|인정됩니다|인정된다|사료됩니다|사료된다|할\s*것입니다|할\s*것이다|보아야\s*합니다|보아야\s*한다)|(?:이라고|라고|다고)\s*(?:봅니다|본다|보입니다|보인다|판단됩니다|판단된다|인정됩니다|인정된다|사료됩니다|사료된다|할\s*것입니다|할\s*것이다|보아야\s*합니다|보아야\s*한다)|는\s*것으로\s*(?:판단됩니다|판단된다|보입니다|보인다|인정됩니다|인정된다|사료됩니다|사료된다)))(?!\s*(?:고|라고|며|면서|는지|인지|여부|는\s*(?:취지|주장|의견|견해|전제)))")
    })
}

fn expc_strict_restrict_or_void_rx() -> &'static fancy_regex::Regex {
    static R: OnceLock<fancy_regex::Regex> = OnceLock::new();
    R.get_or_init(|| {
        frx(r"(?:무효(?:입니다|이다|다|라\s*할\s*것(?:입니다|이다)|라고\s*(?:봅니다|본다|보입니다|보인다|판단됩니다|판단된다|인정됩니다|인정된다|사료됩니다|사료된다|할\s*것입니다|할\s*것이다|보아야\s*합니다|보아야\s*한다)|인\s*것으로\s*(?:판단됩니다|판단된다|보입니다|보인다|인정됩니다|인정된다|사료됩니다|사료된다)|이고|이며|이므로)|효력이\s*없(?:습니다|다|다\s*할\s*것(?:입니다|이다)|다고\s*(?:봅니다|본다|보입니다|보인다|판단됩니다|판단된다|인정됩니다|인정된다|사료됩니다|사료된다|할\s*것입니다|할\s*것이다|보아야\s*합니다|보아야\s*한다)|는\s*것으로\s*(?:판단됩니다|판단된다|보입니다|보인다|인정됩니다|인정된다|사료됩니다|사료된다)|고|으며|으므로|으나|지만)|(?:적용|제한|거부|불허|부과|강제|배제|축소)할\s*수(?:는|도)?\s*없(?:습니다|다|다\s*할\s*것(?:입니다|이다)|고|으며|으므로|다고\s*(?:봅니다|본다|보입니다|보인다|판단됩니다|판단된다|인정됩니다|인정된다|사료됩니다|사료된다|할\s*것)|는\s*것으로\s*(?:판단됩니다|판단된다|보입니다|보인다|인정됩니다|인정된다|사료됩니다|사료된다)|으나|지만)|적용되지\s*(?:아니합|않습|아니한|않는)(?:니다|다))(?!\s*(?:고|라고|며|면서|는지|인지|여부|는\s*(?:취지|주장|의견|견해|전제)))")
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExpcSec {
    Hoedap,
    Iyu,
}

/// 문장 판정 결과. `clause` 는 부정 결론 뒤 역접 꼬리 절을 판정 근거로 삼은 경우 그 꼬리 절의
/// 바이트 범위 `[start, end)` 이고, 문장 전체를 근거로 삼았으면 `None` 이다.
/// 대상 귀속은 이 절 범위 안의 대상으로 한정하고, 꼬리 절에 대상이 없을 때만 역접 앞 대상
/// (같은 주어)에 귀속한다 (`INV-05`, `INV-10`).
#[derive(Clone, Copy)]
struct ExpcRulingScope {
    ruling: &'static str,
    clause: Option<(usize, usize)>,
}

fn expc_ruling_of(sent: &str, sec: ExpcSec) -> Option<&'static str> {
    expc_ruling_scoped(sent, sec).map(|r| r.ruling)
}

fn expc_ruling_scoped(sent: &str, sec: ExpcSec) -> Option<ExpcRulingScope> {
    if expc_neg_conflict_rx().is_match(sent) {
        return expc_ruling_after_adversative(sent, sec);
    }
    expc_ruling_positive(sent, sec).map(|ruling| ExpcRulingScope {
        ruling,
        clause: None,
    })
}

/// 질의자 주장·소수 견해·가정적 한정해석 함정 문장 표지. 역접 꼬리 판정과 문장 경계
/// 역접 이어받기(부정 문장의 `neg_carry` 생성) 양쪽에서 같은 기준으로 격리한다 (`INV-05`).
const EXPC_TRAP_MARKERS: &[&str] = &[
    "주장",
    "의견",
    "견해",
    "만일",
    "만약",
    "해석한다면",
    "해석하게 되면",
    "본다면",
    "보게 되면",
    "소극",
    "원칙이나",
    "전제로",
    "소지",
    "우려",
    "염려",
];

/// 부정 결론 뒤 역접(`아니하나`·`않으나`·`볼 수 없으나` 등)으로 이어지는 독립 긍정 판정만
/// 분리해 평가한다 (`INV-05` 과잉 억제 방지). 질의자 주장·가정·한정해석 함정 마커가 있는
/// 문장은 종전대로 문장 전체를 억제하고, 역접 뒤 꼬리 자체가 부정 결론이면 방출하지 않는다.
fn expc_ruling_after_adversative(sent: &str, sec: ExpcSec) -> Option<ExpcRulingScope> {
    if EXPC_TRAP_MARKERS.iter().any(|m| sent.contains(m)) {
        return None;
    }
    for m in expc_neg_conflict_rx().find_iter(sent) {
        let Some(tail) = expc_adversative_tail(&sent[m.end()..]) else {
            continue;
        };
        // 꼬리 안의 후행 부정 결론 앞부분까지만 긍정 판정으로 평가한다.
        let seg_end = expc_neg_conflict_rx()
            .find(tail)
            .map(|n| n.start())
            .unwrap_or(tail.len());
        if let Some(r) = expc_ruling_positive(&tail[..seg_end], sec) {
            let tail_start = tail.as_ptr() as usize - sent.as_ptr() as usize;
            return Some(ExpcRulingScope {
                ruling: r,
                clause: Some((tail_start, tail_start + seg_end)),
            });
        }
    }
    None
}

// 역접 꼬리 절·역접 문장이 스스로 명시 주어를 갖는지 판별하는 표지: 조문 주어
// (`제4조는`·`제2항이`), 관계절 주어(`제4조에서 정한`), 다른 규범 지칭(`다른 고시`·`별도의 훈령`·
// `별개 고시`·`다른 기관의 지침`), 그리고 규범 종류 주어(`서울특별시 조례는`·`법률은`·`시행령은`).
// 명시 주어가 있는데 대상 귀속에 실패하면 역접 앞 공통 주어나 직전 부정 문장 대상으로
// 대신 채우지 않는다 (`INV-05`, `INV-10`).
fn expc_explicit_subject_rx() -> &'static fancy_regex::Regex {
    static R: OnceLock<fancy_regex::Regex> = OnceLock::new();
    R.get_or_init(|| {
        frx(r"제\s*\d+\s*조(?:의\s*\d+)?\s*(?:은|는|이|가)|제\s*\d+\s*(?:항|호)\s*(?:은|는|이|가)|제\s*\d+\s*(?:조(?:의\s*\d+)?|항|호)\s*에서\s*(?:정한|정하고|정해진|정해놓은|규정한|규정하고|규정된|마련한|마련된|예정한|허용한|위임한|위임된|수권한|수권된)|(?:다른|또\s*다른|또다른|별도의?|별개의?|기타|그\s*밖의|이\s*외의|타)\s*(?:[가-힣]{1,8}\s+){0,2}(?:고시|훈령|예규|지침|공고|요령|세칙|준칙|규정|기준|조례|법률|법령|시행령|시행규칙|규칙|헌법|조약|협약|협정)|(?:^|[^가-힣])(?:조례|법률|법령|대통령령|총리령|부령|시행령|시행규칙|규칙|헌법|조약|협약|협정|명령|법)(?:은|는|이|가)(?!\s*(?:위임한|위임하고|위임된|위임받은|수권한|수권하고|수권된|수권받은|정한|정하고|정해진|정해놓은|규정한|규정하고|규정된|예정한|허용한|마련한|마련된))")
    })
}

/// 역접 꼬리 절의 명시 주어 표지: 괄호 명칭(`「…」`) 또는 `expc_explicit_subject_rx`.
fn expc_clause_has_explicit_subject(clause: &str) -> bool {
    clause.contains('「') || expc_explicit_subject_rx().is_match(clause).unwrap_or(false)
}

/// 문장 경계 역접 이어받기 대상 문장이 대상 표지(괄호 명칭·명시 주어·조문 번호)를 하나라도
/// 갖고 있는지 판별한다. 표지가 있으면 이어받지 않는다.
fn expc_sentence_has_target_marker(sent: &str) -> bool {
    expc_clause_has_explicit_subject(sent) || detc_art_rx().is_match(sent)
}

/// 문장 경계 역접 이어받기 판정에서 문장 선두로 인정하는 역접 부사 목록.
const EXPC_ADVERSATIVE_LEADS: &[&str] = &[
    "그러나",
    "다만",
    "한편",
    "반면",
    "하지만",
    "그렇지만",
    "그런데",
];

/// 문장이 역접 부사로 시작하는지(문장 경계 마침표·세미콜론 뒤 역접 이어받기 판정).
fn expc_adversative_lead(sent: &str) -> bool {
    let t = sent.trim_start();
    EXPC_ADVERSATIVE_LEADS.iter().any(|w| t.starts_with(w))
}

/// 문자열 선두의 역접 부사(`그러나`·`다만`·…)와 뒤따르는 공백·구두점을 건너뛴 바이트 오프셋.
/// 문장 경계 역접 이어받기 문장이 `그러나 제2항은 …`처럼 맨 항·호로 시작할 때 상대 참조
/// (`last_art_ctx`) 파싱이 부사에 가로막히지 않게 한다 (`INV-05`, `INV-10`).
fn expc_adversative_lead_prefix_bytes(s: &str) -> usize {
    let t = s.trim_start();
    let ws = s.len() - t.len();
    for w in EXPC_ADVERSATIVE_LEADS {
        if let Some(rest) = t.strip_prefix(w) {
            let after = rest.trim_start_matches([' ', ',', '·', '\n']);
            if rest.is_empty() || rest.len() != after.len() {
                return ws + w.len() + (rest.len() - after.len());
            }
        }
    }
    0
}

/// 역접 부사로 시작하는 문장에서 부사·구두점 뒤가 곧바로 법령 표지 없는 조문 참조인지
/// 판별한다(`그러나 제4조는 ...`). 이때만 직전 부정 문장의 법령을 이어받는다.
fn expc_adversative_bare_art(sent: &str) -> bool {
    let t = sent.trim_start();
    for w in EXPC_ADVERSATIVE_LEADS {
        if let Some(rest) = t.strip_prefix(w) {
            let r = rest.trim_start_matches([' ', ',', '·']);
            return detc_art_rx().find(r).is_some_and(|m| m.start() == 0);
        }
    }
    false
}

/// 부정 가드 매치 직후에 올 수 있는 역접 연결 어미·표현 전수(`INV-10` 표 기반 대조 테스트가
/// 전 항목을 개별 고정한다). `아니`/`않` 뒤에 붙는 형태를 순서대로 검사한다.
const EXPC_ADVERSATIVE_SUFFIXES: &[&str] = &[
    "함에도 불구하고",
    "음에도 불구하고",
    "에도 불구하고",
    "하면서도",
    "습니다만",
    "합니다만",
    "하면서",
    "하지만",
    "하더라도",
    "하되",
    "더라도",
    "하나",
    "하고",
    "하며",
    "으나",
    "지만",
    "우나",
    "면서",
    "나",
    "고",
    "며",
];

/// 부정 가드 매치 직후의 역접 연결을 건너뛴 꼬리를 반환한다. 연결이 없으면 `None`.
fn expc_adversative_tail(rest: &str) -> Option<&str> {
    for suf in EXPC_ADVERSATIVE_SUFFIXES {
        if let Some(tail) = rest.strip_prefix(suf) {
            if tail.is_empty() || tail.starts_with([' ', ',', '·', '\n']) {
                return Some(tail.trim_start_matches([' ', ',', '·']));
            }
        }
    }
    // 종결어미 뒤 역접 부사(`위반되지 아니합니다, 그러나 ...`) 형태.
    let mut tail = rest.trim_start_matches([' ', ',', '·']);
    for ending in ["합니다", "습니다", "이다", "다", "음", "임"] {
        if let Some(t) = tail.strip_prefix(ending) {
            tail = t.trim_start_matches([' ', ',', '·']);
            break;
        }
    }
    for adv in ["반면", "그러나", "한편", "다만"] {
        if let Some(t) = tail.strip_prefix(adv) {
            if t.is_empty() || t.starts_with([' ', ',', '·', '\n']) {
                return Some(t.trim_start_matches([' ', ',', '·']));
            }
        }
    }
    None
}

fn expc_ruling_positive(sent: &str, sec: ExpcSec) -> Option<&'static str> {
    let has_deleg = expc_deleg_exceed_cue_rx().is_match(sent);
    let has_sup = expc_superior_violation_cue_rx().is_match(sent);
    let has_nobind = expc_no_binding_cue_rx().is_match(sent);
    if !has_deleg && !has_sup && !has_nobind {
        return None;
    }
    let has_concl = expc_conflict_conclusion_rx()
        .is_match(sent)
        .unwrap_or(false);
    if !has_concl {
        return None;
    }
    if has_deleg {
        return Some("위임범위일탈");
    }
    if has_sup {
        return Some("상위법령위반");
    }
    match sec {
        ExpcSec::Hoedap => Some("대외적구속력부인"),
        ExpcSec::Iyu => {
            if expc_strict_restrict_or_void_rx()
                .is_match(sent)
                .unwrap_or(false)
            {
                Some("대외적구속력부인")
            } else {
                None
            }
        }
    }
}

expc_re_static!(
    expc_basis_before_rx,
    r"(?:모법인|모법으로서|상위법령인|상위법인|상위규범인|상위고시인|근거법령인|근거규정인|위임근거인|수권법률인|수권법령인)\s*\z"
);

expc_re_static!(
    expc_basis_after_rx,
    r"^\s*(?:의\s*(?:위임|취지|규정|목적|한계|범위|정신)|에\s*(?:위반|위배|저촉|배치|반(?:하|한|함)|어긋(?:나|난|났|날)|근거|위임받은|수권된|수권받은|정해진|정해놓은|규정된|(?:의하여|의해서|의한|의해|의하|따라)\s*(?:위임)|(?:의하여|의해서|의해|따라)\s+[^,.;()\n]{0,45}?(?:정한|정해진|규정한|규정된|수권한|수권된|위임한|위임된|마련한|마련된|제정한|제정된|발령한|발령된|고시한|고시된))|(?:에서|이|가)\s*(?:위임한|위임하고|위임된|위임받은|수권한|수권하고|수권된|수권받은|정한|정하고|정해진|정해놓은|규정한|규정하고|규정된|예정한|허용한|마련한|마련된)|(?:으로|로)부터\s*(?:위임|수권|위임받은|수권된)|(?:과|와)\s*(?:상충|충돌|모순|배치)(?:되|하|하여))"
);

// 비교 기준으로 인용된 타법령 조문 표지(`「가시험법」 제10조에 위반`·`…과 상충`).
// 이런 상위법령 조문 캡처는 처분 대상 행정규칙의 문맥(`같은 조`·맨 항 이어받기)을 끊지 않는다.
// 비교 표지가 없는 타법령 조문 참조는 종전대로 문맥을 끊는다 (`INV-05`, `INV-10`).
expc_re_static!(
    expc_compare_basis_after_rx,
    r"^\s*(?:에\s*(?:위반|위배|저촉|배치|반(?:하|한|함)|어긋(?:나|난|났|날))|(?:과|와)\s*(?:상충|충돌|모순|배치))"
);

expc_re_static!(
    expc_accusative_non_target_after_rx,
    r"^\s*(?:을|를)\s*(?:위반|어긴|적용|따른|근거로|준수)"
);

expc_re_static!(
    expc_target_subject_verb_rx,
    r"^\s*(?:에서|이|가)\s*(?:위임한|위임하고|위임된|수권한|수권하고|수권된|정한|정하고|정해진|규정한|규정하고|규정된|예정한|허용한|마련한|마련된)(?:\s+있는)?\s+"
);

fn expc_is_target_subject_rel(tail: &str) -> bool {
    let Some(m) = expc_target_subject_verb_rx().find(tail) else {
        return false;
    };
    for tok in tail[m.end()..].split_whitespace().take(10) {
        if tok
            .chars()
            .any(|c| matches!(c, ',' | ';' | '(' | ')' | '[' | ']' | ':' | '\n'))
        {
            return false;
        }
        let t = tok.trim_end_matches(['.', '·']);
        let is_verb_form = t.ends_with("하는") || t.ends_with("되는");
        if !is_verb_form {
            if let Some(stem) = t.strip_suffix('은').or_else(|| t.strip_suffix('는')) {
                if !["이", "그", "저", "위"].contains(&stem) {
                    return true;
                }
            }
            if let Some(stem) = t.strip_suffix('이').or_else(|| t.strip_suffix('가')) {
                if stem.chars().count() >= 2 && !["없", "같", "달", "아니"].contains(&stem) {
                    return true;
                }
            }
        }
        if t.chars().count() > 1
            && ["나", "고", "며", "여", "면", "서", "어", "아", "다"]
                .iter()
                .any(|e| t.ends_with(e))
        {
            return false;
        }
    }
    false
}

fn expc_is_excluded_after(tail: &str) -> bool {
    if expc_accusative_non_target_after_rx().is_match(tail) {
        return true;
    }
    expc_basis_after_rx().is_match(tail) && !expc_is_target_subject_rel(tail)
}

expc_re_static!(
    expc_old_prefix_rx,
    r"(?:개정\s*전의?|개정되기\s*전의?|종전의?)\s*\z"
);

fn expc_is_old_prefix(before: &str) -> bool {
    detc_gu_rx().is_match(before).unwrap_or(false) || expc_old_prefix_rx().is_match(before)
}

fn expc_unbracketed_boundary_ok(before: &str) -> bool {
    let b = before.trim_end();
    if b.is_empty() {
        return true;
    }
    if b.ends_with([',', '.', ';', ':', ')', ']', '」', '’', '”', '·']) {
        return true;
    }
    if expc_is_old_prefix(before) {
        return true;
    }
    let last_tok = b.rsplit(char::is_whitespace).next().unwrap_or(b);
    if matches!(
        last_tok,
        "현행"
            | "당해"
            | "해당"
            | "위"
            | "동"
            | "같은"
            | "한편"
            | "그러나"
            | "다만"
            | "따라서"
            | "그러므로"
            | "즉"
            | "결국"
            | "반면"
            | "또한"
            | "아울러"
            | "특히"
            | "우선"
            | "먼저"
            | "및"
            | "또는"
            | "경우"
    ) {
        return true;
    }
    [
        "은",
        "는",
        "이",
        "가",
        "을",
        "를",
        "의",
        "에",
        "에서",
        "에게",
        "으로",
        "로",
        "과",
        "와",
        "이나",
        "나",
        "부터",
        "까지",
        "도",
        "만",
        "인",
        "된",
        "한",
        "하는",
        "되는",
        "따른",
        "의한",
        "관한",
        "대한",
        "달리",
        "따라",
        "의하여",
        "의해",
        "위하여",
        "위해",
        "통하여",
        "통해",
        "불구하고",
        "의하면",
        "따르면",
        "보면",
        "살펴보면",
        "경우에는",
        "있어",
        "있어서",
        "관련하여",
        "비추어",
    ]
    .iter()
    .any(|suf| last_tok.chars().count() > suf.chars().count() && last_tok.ends_with(suf))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnknownBracket {
    None,
    /// `「미등록법」`·`「미등록 시행령」` 등 비행정규칙(법률·대통령령·부령·조례·조약): 현재 조문만 비대상이고 직전 행정규칙 대용어(`같은 고시`) 문맥은 유지한다.
    NonAdmin,
    /// `「미등록 고시」` 등 다른 행정규칙 또는 불명 명칭: 직전 행정규칙 대용어 문맥까지 끊어 오귀속을 막는다.
    AdminOrOther,
}

fn classify_unknown_bracket(inner: &str) -> UnknownBracket {
    let nm = norm(inner);
    if nm.ends_with("법")
        || nm.ends_with("법률")
        || nm.ends_with("시행령")
        || nm.ends_with("시행규칙")
        || nm.ends_with("조례")
        || nm.ends_with("조약")
        || nm.ends_with("협약")
        || nm.ends_with("협정")
        || (nm.ends_with("령") && !nm.ends_with("훈령") && !nm.ends_with("요령"))
    {
        UnknownBracket::NonAdmin
    } else {
        UnknownBracket::AdminOrOther
    }
}

fn expc_law_before(
    ck: &Checker,
    ms: &str,
    mb: &[usize],
    pos_c: usize,
    mut acc: Option<&mut ExpcWitnessAcc>,
) -> (Option<usize>, bool, usize, usize, UnknownBracket) {
    let mut lookup = |nm: &str| -> Option<usize> {
        match acc.as_deref_mut() {
            Some(a) => a.probe_byname(ck, nm),
            None => ck.byname.get(nm).copied(),
        }
    };
    let base_c = pos_c.saturating_sub(90);
    let slice = &ms[mb[base_c]..mb[pos_c]];
    let head = slice.trim_end();
    let head_chars = head.chars().count();
    let name_end_c = base_c + head_chars;
    if head.ends_with('」') {
        if let Some(i) = head.rfind('「') {
            let inner = &head[i + '「'.len_utf8()..head.len() - '」'.len_utf8()];
            if let Some(li) = lookup(&norm(inner)) {
                let gu = expc_is_old_prefix(&head[..i]);
                let start_c = base_c + head[..i].chars().count();
                return (Some(li), gu, start_c, name_end_c, UnknownBracket::None);
            }
            return (None, false, pos_c, pos_c, classify_unknown_bracket(inner));
        }
        return (None, false, pos_c, pos_c, UnknownBracket::AdminOrOther);
    }
    let mut starts = vec![0usize];
    let mut in_sp = false;
    for (idx, ch) in head.char_indices() {
        if ch.is_whitespace() {
            in_sp = true;
        } else if in_sp {
            starts.push(idx);
            in_sp = false;
        }
    }
    for st in starts {
        if st > 0 && !expc_unbracketed_boundary_ok(&head[..st]) {
            continue;
        }
        let nm = norm(&head[st..]);
        if let Some(rest) = nm.strip_prefix('구') {
            if lookup(&nm).is_none() {
                if let Some(li) = lookup(rest) {
                    let start_c = base_c + head[..st].chars().count();
                    return (Some(li), true, start_c, name_end_c, UnknownBracket::None);
                }
            }
        }
        if let Some(li) = lookup(&nm) {
            let gu = expc_is_old_prefix(&head[..st]);
            let start_c = base_c + head[..st].chars().count();
            return (Some(li), gu, start_c, name_end_c, UnknownBracket::None);
        }
    }
    (None, false, pos_c, pos_c, UnknownBracket::None)
}

fn expc_same_admin_rule_before(s: &str) -> bool {
    let t = s.trim_end();
    const ANAPHORA: &[&str] = &[
        "같은 고시",
        "같은고시",
        "같은 훈령",
        "같은훈령",
        "같은 예규",
        "같은예규",
        "같은 지침",
        "같은지침",
        "같은 공고",
        "같은공고",
        "같은 규정",
        "같은규정",
        "같은 기준",
        "같은기준",
        "같은 요령",
        "같은요령",
        "같은 세칙",
        "같은세칙",
        "같은 준칙",
        "같은준칙",
        "동 고시",
        "동고시",
        "동 훈령",
        "동훈령",
        "동 예규",
        "동예규",
        "동 지침",
        "동지침",
        "동 공고",
        "동 규정",
        "동규정",
        "동 기준",
        "위 고시",
        "위 훈령",
        "위 예규",
        "위 지침",
        "위 공고",
        "위 규정",
        "위 기준",
        "해당 고시",
        "해당 훈령",
        "해당 예규",
        "해당 지침",
        "해당 공고",
        "해당 규정",
        "해당 기준",
        "해당 요령",
        "이 사안의 고시",
        "이 사안 고시",
        "이 사건 고시",
        "이 사건 훈령",
        "이 사건 예규",
        "이 사건 지침",
        "이 사건 규정",
        "이 고시",
        "이고시",
        "이 훈령",
        "이훈령",
        "이 예규",
        "이예규",
        "이 지침",
        "이지침",
        "이 공고",
        "이공고",
        "이 규정",
        "이규정",
        "이 기준",
        "이기준",
        "이 요령",
        "이요령",
        "이 세칙",
        "이세칙",
        "이 준칙",
        "이준칙",
    ];
    for suf in ANAPHORA {
        if let Some(before) = t.strip_suffix(suf) {
            if !before
                .chars()
                .next_back()
                .is_some_and(|c| ('가'..='힣').contains(&c))
            {
                return true;
            }
        }
    }
    false
}

expc_re_static!(
    expc_norm_noun_in_between_rx,
    r"(?:「|」|법률|시행령|시행규칙|대통령령|총리령|부령|조례|고시|훈령|예규|지침|공고|세칙|준칙|요령|(?:^|[^가-힣])(?:법|영|규칙)(?:[^가-힣]|\z))"
);
expc_re_static!(
    expc_coord_or_range_end_rx,
    r"(?:및|또는|과|와|이나|나|,|·|ㆍ|부터|에서|내지|~|∼|～|–|—|-)\s*\z"
);

fn expc_can_chain_prev_cap(between_ms: &str) -> bool {
    let b = between_ms.trim();
    if b.is_empty() {
        return false;
    }
    !expc_norm_noun_in_between_rx().is_match(b) && expc_coord_or_range_end_rx().is_match(between_ms)
}

fn expc_unique_title_admin_law(
    title: &str,
    ck: &Checker,
    mut acc: Option<&mut ExpcWitnessAcc>,
) -> Option<(usize, bool)> {
    if strip(title).is_empty() {
        return None;
    }
    let mut found: Option<(usize, bool)> = None;
    let tb = char_bytes(title);
    let (ms, mb) = detc_mask(title, &tb);
    let mut search_from = 0usize;
    while let Some(open_rel) = title[search_from..].find('「') {
        let open = search_from + open_rel;
        let after_open = open + '「'.len_utf8();
        let Some(close_rel) = title[after_open..].find('」') else {
            break;
        };
        let close = after_open + close_rel;
        let inner = &title[after_open..close];
        let li_opt = match acc.as_deref_mut() {
            Some(a) => a.probe_byname(ck, &norm(inner)),
            None => ck.byname.get(&norm(inner)).copied(),
        };
        if let Some(li) = li_opt {
            if is_admin_rule_law(&ck.laws[li]) {
                let old = expc_is_old_prefix(&title[..open]);
                match found {
                    None => found = Some((li, old)),
                    Some((prev_li, _)) if prev_li == li => {}
                    Some(_) => return None,
                }
            }
        }
        search_from = close + '」'.len_utf8();
    }
    for am in detc_art_rx().captures_iter(&ms) {
        let am_s_c = ci_of(&mb, am.get(0).unwrap().start());
        let (li_opt, old, _, name_end_c, _) =
            expc_law_before(ck, &ms, &mb, am_s_c, acc.as_deref_mut());
        if let Some(li) = li_opt {
            if is_admin_rule_law(&ck.laws[li]) {
                let between = &title[tb[name_end_c]..tb[am_s_c]];
                let is_old = old || detc_old_rx().is_match(between);
                match found {
                    None => found = Some((li, is_old)),
                    Some((prev_li, prev_old)) if prev_li == li => {
                        found = Some((li, prev_old || is_old));
                    }
                    Some(_) => return None,
                }
            }
        }
    }
    found
}

#[derive(Clone)]
struct ExpcTarget {
    law_idx: usize,
    code: Code,
    old: bool,
    para: i64,
    item: Code,
    partial: bool,
    phrases: Vec<String>,
    unit: String,
    /// 대상 참조가 시작하는 문장 내 문자 인덱스(역접 꼬리 절 범위 판정용).
    pos: usize,
}

fn expc_targets_in_section(
    text: &str,
    sec: ExpcSec,
    init_admin_law: Option<(usize, bool)>,
    ck: &Checker,
    mut acc: Option<&mut ExpcWitnessAcc>,
) -> R<Vec<(&'static str, Vec<ExpcTarget>)>> {
    let mut out = Vec::new();
    let mut last_admin_law: Option<(usize, bool)> = init_admin_law;
    // 직전 문장이 부정 결론으로 억제됐을 때 그 대상을 다음 역접 문장으로 넘긴다(문장 경계 역접 이어받기).
    let mut neg_carry: Option<(Vec<ExpcTarget>, (usize, bool))> = None;
    // `같은 조 제2항` 같은 상대 참조가 문장 경계를 넘어 이어지도록 대상 문맥을 문장 간 유지한다.
    let mut last_art_ctx: Option<(usize, Code, bool, i64, Code)> = None;
    for sent in expc_split_sents(text) {
        let rscope = expc_ruling_scoped(&sent, sec);
        let sb = char_bytes(&sent);
        let (ms, mb) = detc_mask(&sent, &sb);
        let ms_len_c = mb.len() - 1;
        let adv_lead = expc_adversative_lead(&sent);
        let starts_with_bare_art = detc_art_rx()
            .find(&ms)
            .is_some_and(|m| ms[..m.start()].trim().is_empty());
        let adv_lead_bare_art = adv_lead && expc_adversative_bare_art(&sent);
        // 직전 부정 결론 문장을 이어받는 문장에서 법령 표지 없는 조문 참조는 그 문장 대상의
        // 행정규칙으로 귀속한다(문장 경계 `;` 뒤 `제4조는 ...`, `그러나 제4조는 ...` 등).
        // `다른 고시 제4조`·`가시험법 제10조`처럼 표지 있는 타대상은 이 경로로 귀속하지 않는다.
        let neg_law_fallback: Option<(usize, bool)> = if starts_with_bare_art || adv_lead_bare_art {
            neg_carry.as_ref().map(|(_, law)| *law)
        } else {
            None
        };
        let mut unit_bounds: Vec<(usize, usize)> = Vec::new();
        let mut pos_b = 0usize;
        while pos_b <= ms.len() {
            match detc_unit_rx().find_from_pos(&ms, pos_b) {
                Ok(Some(m)) => {
                    unit_bounds.push((ci_of(&mb, m.start()), ci_of(&mb, m.end())));
                    pos_b = if m.end() > pos_b {
                        m.end()
                    } else if pos_b < ms.len() {
                        pos_b + ms[pos_b..].chars().next().unwrap().len_utf8()
                    } else {
                        break;
                    };
                }
                _ => break,
            }
        }

        let mut targets = Vec::new();
        let mut last_unit_cap: Option<(usize, usize, Code, bool)> = None;
        let mut pos_c = 0usize;
        let mut open_qual = false;
        for (end_c, next_pos_c) in unit_bounds
            .iter()
            .copied()
            .chain(std::iter::once((ms_len_c, ms_len_c)))
        {
            let (u0, u1) = (pos_c, end_c);
            pos_c = next_pos_c;
            let u_ms = &ms[mb[u0]..mb[u1]];
            if open_qual {
                open_qual = !u_ms.contains("부분");
                continue;
            }
            let qpos_c = match detc_qual_rx().find(u_ms) {
                Ok(Some(qm)) => {
                    let qs = ci_of(&mb, mb[u0] + qm.start());
                    let qe = ci_of(&mb, mb[u0] + qm.end());
                    open_qual = !ms[mb[qe]..mb[u1]].contains("부분");
                    qs
                }
                _ => {
                    open_qual = false;
                    u1
                }
            };
            let mut caps: Vec<(usize, usize, Code)> = Vec::new();
            for am in detc_art_rx().captures_iter(u_ms) {
                let am0 = am.get(0).unwrap();
                let am_s_c = ci_of(&mb, mb[u0] + am0.start());
                let am_e_c = ci_of(&mb, mb[u0] + am0.end());
                if am_s_c < qpos_c {
                    let code = artnum(&am[1], am.get(2).map_or("", |x| x.as_str()))?;
                    caps.push((am_s_c, am_e_c, code));
                }
            }
            if caps.is_empty() {
                if let Some((li, ref prev_code, prev_old, prev_para, ref prev_item)) =
                    last_art_ctx.clone()
                {
                    let u_q_raw = &ms[mb[u0]..mb[qpos_c]];
                    let lead_b = expc_adversative_lead_prefix_bytes(u_q_raw);
                    let lead_c = u_q_raw[..lead_b].chars().count();
                    let u_q_ms = &u_q_raw[lead_b..];
                    if expc_is_excluded_after(u_q_ms) {
                        last_art_ctx = None;
                        continue;
                    }
                    let subs = parse_detc_subunits(u_q_ms, prev_para, prev_item, true)?;
                    if !subs.is_empty() {
                        if let Some(sub_m) = detc_rel_head_rx().find(u_q_ms) {
                            if expc_is_excluded_after(&u_q_ms[sub_m.end()..]) {
                                last_art_ctx = None;
                                continue;
                            }
                        }
                        let unit_full = strip(&sent[sb[u0]..sb[u1]]);
                        let unit: String = unit_full.chars().take(200).collect();
                        let base_partial = detc_partial_rx().is_match(&ms[mb[u0]..mb[u1]]);
                        let phrases = detc_phrases(&sent, &sb, &ms, &mb, u0, u1);
                        let rel_pos =
                            u0 + lead_c + u_q_ms.chars().take_while(|c| c.is_whitespace()).count();
                        for (para, item, has_mok) in subs {
                            last_art_ctx =
                                Some((li, prev_code.clone(), prev_old, para, item.clone()));
                            targets.push(ExpcTarget {
                                law_idx: li,
                                code: prev_code.clone(),
                                old: prev_old,
                                para,
                                item,
                                partial: base_partial || has_mok,
                                phrases: phrases.clone(),
                                unit: unit.clone(),
                                pos: rel_pos,
                            });
                        }
                    }
                }
                continue;
            }

            let mut prev_cap: Option<(usize, usize, Code)> = last_unit_cap
                .as_ref()
                .map(|(li, e, c, _)| (*li, *e, c.clone()));
            for ci in 0..caps.len() {
                let (am_s_c, am_e_c, ref code) = caps[ci];
                let next_s_c = if ci + 1 < caps.len() {
                    caps[ci + 1].0
                } else {
                    u1
                };
                let (li_opt, old, name_start_c, name_end_c, explicit_unknown) =
                    expc_law_before(ck, &ms, &mb, am_s_c, acc.as_deref_mut());
                // 상위법령을 비교 기준으로 인용한 캡처(`제10조에 위반`)는 처분 대상 행정규칙의
                // 문맥을 끊지 않는다: 다음 문장의 `제2항은`·`같은 조 제2항은` 이어받기 유지 (`INV-05`).
                let compare_basis_after =
                    expc_compare_basis_after_rx().is_match(&ms[mb[am_e_c]..mb[next_s_c]]);

                let mut cur: Option<usize> = None;
                let mut cur_old = false;
                if let Some(li) = li_opt {
                    let pre_lo = name_start_c.saturating_sub(16);
                    let basis_prefix =
                        expc_basis_before_rx().is_match(&ms[mb[pre_lo]..mb[name_start_c]]);
                    if !is_admin_rule_law(&ck.laws[li]) || basis_prefix {
                        if !(compare_basis_after && !is_admin_rule_law(&ck.laws[li])) {
                            last_art_ctx = None;
                        }
                        prev_cap = None;
                        last_unit_cap = None;
                        continue;
                    }
                    let between = &sent[sb[name_end_c]..sb[am_s_c]];
                    cur = Some(li);
                    cur_old = old || detc_old_rx().is_match(between);
                    last_admin_law = Some((li, cur_old));
                } else if explicit_unknown != UnknownBracket::None {
                    if explicit_unknown == UnknownBracket::AdminOrOther {
                        last_admin_law = None;
                    }
                    if !(compare_basis_after && explicit_unknown == UnknownBracket::NonAdmin) {
                        last_art_ctx = None;
                    }
                    prev_cap = None;
                    last_unit_cap = None;
                    continue;
                } else {
                    let pre_lo = am_s_c.saturating_sub(24);
                    let pre_seg = &ms[mb[pre_lo]..mb[am_s_c]];
                    if let Some((lli, lold)) = last_admin_law {
                        if expc_same_admin_rule_before(pre_seg) {
                            cur = Some(lli);
                            cur_old = lold || detc_old_rx().is_match(&sent[sb[pre_lo]..sb[am_s_c]]);
                        } else if detc_same_law_before(pre_seg) {
                            last_art_ctx = None;
                            prev_cap = None;
                            last_unit_cap = None;
                            continue;
                        } else if let Some((p_li, p_e_c, _)) = prev_cap {
                            if expc_can_chain_prev_cap(&ms[mb[p_e_c]..mb[am_s_c]]) {
                                let prev_old = last_unit_cap
                                    .as_ref()
                                    .filter(|(uli, _, _, _)| *uli == p_li)
                                    .map(|(_, _, _, o)| *o)
                                    .unwrap_or(lold);
                                cur = Some(p_li);
                                cur_old = prev_old;
                            }
                        }
                    }
                    // 문장 경계 역접 이어받기: 직전 부정 결론 문장과 이어지는 문장에서
                    // 법령 표지 없는 조문 참조는 그 부정 문장 대상의 행정규칙으로 귀속한다.
                    if cur.is_none() {
                        if let Some((lli, lold)) = neg_law_fallback {
                            cur = Some(lli);
                            cur_old = lold;
                        }
                    }
                }

                let Some(li) = cur else {
                    last_art_ctx = None;
                    prev_cap = None;
                    last_unit_cap = None;
                    continue;
                };

                let add_lo = u0.max(am_s_c.saturating_sub(10));
                if detc_addenda_rx().is_match(&ms[mb[add_lo]..mb[am_s_c]]) {
                    last_art_ctx = None;
                    prev_cap = None;
                    last_unit_cap = None;
                    continue;
                }

                let tail_ms = &ms[mb[am_e_c]..mb[next_s_c]];
                let after_sub_start = detc_rel_head_rx()
                    .find(tail_ms)
                    .map(|m| {
                        let mut p = m.end();
                        if let Some(me) = detc_take_mok(&tail_ms[p..]) {
                            p += me;
                        }
                        p
                    })
                    .unwrap_or(0);
                if expc_is_excluded_after(&tail_ms[after_sub_start..]) {
                    last_art_ctx = None;
                    prev_cap = None;
                    last_unit_cap = None;
                    continue;
                }

                let unit_full = strip(&sent[sb[u0]..sb[u1]]);
                let unit: String = unit_full.chars().take(200).collect();
                if let Some((p_li, p_e_c, ref p_code)) = prev_cap {
                    if p_li == li {
                        let sep = strip(&ms[mb[p_e_c]..mb[am_s_c]]);
                        let is_rng =
                            matches!(sep, "부터" | "내지" | "~" | "∼" | "～" | "–" | "—" | "-")
                                || (sep == "에서"
                                    && ms[mb[am_e_c]..mb[next_s_c]]
                                        .trim_start()
                                        .starts_with("까지"));
                        if is_rng {
                            let lid = ck.laws[li].id.clone();
                            let mids = match acc.as_deref_mut() {
                                Some(a) => a.probe_range_mids(ck, &lid, p_code, code),
                                None => {
                                    let mut m: Vec<Code> = ck
                                        .idx(&lid)
                                        .map(|idx| {
                                            idx.iter()
                                                .filter(|(c, arts)| {
                                                    *c > p_code
                                                        && *c < code
                                                        && arts.iter().any(|a| !a.deleted)
                                                })
                                                .map(|(c, _)| c.clone())
                                                .collect()
                                        })
                                        .unwrap_or_default();
                                    m.sort();
                                    m
                                }
                            };
                            for mc in mids {
                                targets.push(ExpcTarget {
                                    law_idx: li,
                                    code: mc,
                                    old: cur_old,
                                    para: 0,
                                    item: Code::S(0),
                                    partial: false,
                                    phrases: vec![],
                                    unit: unit.clone(),
                                    pos: am_s_c,
                                });
                            }
                        }
                    }
                }

                let subs = parse_detc_subunits(tail_ms, 0, &Code::S(0), false)?;
                let base_partial = detc_partial_rx().is_match(tail_ms);
                let phrases = detc_phrases(&sent, &sb, &ms, &mb, am_e_c, next_s_c);
                for (para, item, has_mok) in subs {
                    last_art_ctx = Some((li, code.clone(), cur_old, para, item.clone()));
                    targets.push(ExpcTarget {
                        law_idx: li,
                        code: code.clone(),
                        old: cur_old,
                        para,
                        item,
                        partial: base_partial || has_mok,
                        phrases: phrases.clone(),
                        unit: unit.clone(),
                        pos: am_s_c,
                    });
                }
                prev_cap = Some((li, am_e_c, code.clone()));
                last_unit_cap = Some((li, am_e_c, code.clone(), cur_old));
            }
        }
        let negated = expc_neg_conflict_rx().is_match(&sent);
        match rscope {
            Some(rs) => {
                let chosen: Vec<ExpcTarget> = match rs.clause {
                    Some((lo_b, hi_b)) => {
                        let (lo_c, hi_c) = (ci_of(&sb, lo_b), ci_of(&sb, hi_b));
                        let in_clause: Vec<ExpcTarget> = targets
                            .iter()
                            .filter(|t| t.pos >= lo_c && t.pos < hi_c)
                            .cloned()
                            .collect();
                        if !in_clause.is_empty() {
                            in_clause
                        } else if expc_clause_has_explicit_subject(&sent[lo_b..hi_b]) {
                            // 꼬리 절에 명시 주어(다른 고시 제4조·제2항은 등)가 있는데 대상
                            // 귀속에 실패했으면 역접 앞 공통 주어로 폴백하지 않는다.
                            Vec::new()
                        } else {
                            // 꼬리 절에 대상이 전혀 없을 때만 역접 앞 대상(공통 주어)에 귀속한다.
                            targets.iter().filter(|t| t.pos < lo_c).cloned().collect()
                        }
                    }
                    None => targets,
                };
                // 문장 경계(마침표·세미콜론) 뒤 역접 부사로 이어지는 문장에 대상이 없으면
                // 직전 부정 결론 문장의 대상을 이어받는다. 다만 그 문장이 대상 표지(괄호 명칭·조문
                // 번호·명시 주어)를 갖고 있으면 귀속 실패 대상을 직전 대상으로 대신 채우지 않는다.
                let chosen =
                    if chosen.is_empty() && adv_lead && !expc_sentence_has_target_marker(&sent) {
                        neg_carry.take().map(|(t, _)| t).unwrap_or_default()
                    } else {
                        chosen
                    };
                if !chosen.is_empty() {
                    out.push((rs.ruling, chosen));
                }
                neg_carry = None;
            }
            None => {
                neg_carry = if negated
                    && !targets.is_empty()
                    && !EXPC_TRAP_MARKERS.iter().any(|m| sent.contains(m))
                {
                    let law = targets
                        .last()
                        .map(|t| (t.law_idx, t.old))
                        .unwrap_or_default();
                    Some((targets, law))
                } else {
                    None
                };
            }
        }
    }
    Ok(out)
}

/// 유권해석 XML 파일 하나를 읽은 결과 (M2-S4, `klaw-verify#4`).
pub struct ExpcFileOut {
    pub seen: bool,
    pub skip: Option<String>,
    /// 사건번호 4개 태그(`안건번호`·`법령해석일련번호`·`해석례일련번호`·`민원법령해석일련번호`) 중
    /// 하나에서 명시적 식별자를 읽었으면 `true`, 모두 비어 `basename` 으로 폴백했으면 `false`.
    pub explicit_case: bool,
    pub faults: Vec<Obj>,
}

pub fn expc_file(ck: &Checker, f: &str) -> R<ExpcFileOut> {
    match std::fs::metadata(f) {
        Ok(m) if m.is_file() => {
            // #24 §5: detc_file·prec_file 과 동일한 입력 크기 상한 — 초과 XML 은 skip.
            if m.len() > MAX_XML_INPUT_BYTES {
                return Ok(ExpcFileOut {
                    seen: false,
                    skip: Some(format!(
                        "입력 크기 상한 초과: {} bytes > {MAX_XML_INPUT_BYTES} bytes",
                        m.len()
                    )),
                    explicit_case: false,
                    faults: vec![],
                });
            }
        }
        Ok(_) => {
            return Ok(ExpcFileOut {
                seen: false,
                skip: Some("일반 파일이 아님".into()),
                explicit_case: false,
                faults: vec![],
            })
        }
        Err(e) => {
            return Ok(ExpcFileOut {
                seen: false,
                skip: Some(format!("읽기 실패: {e}")),
                explicit_case: false,
                faults: vec![],
            })
        }
    }
    let raw = match std::fs::read(f) {
        Ok(r) => r,
        Err(e) => {
            return Ok(ExpcFileOut {
                seen: false,
                skip: Some(format!("읽기 실패: {e}")),
                explicit_case: false,
                faults: vec![],
            })
        }
    };
    expc_bytes_inner(ck, f, &raw, None)
}

pub fn expc_bytes_tracked(
    ck: &Checker,
    f: &str,
    raw: &[u8],
) -> R<(ExpcFileOut, Option<ExpcWitness>)> {
    let acc_cell = RefCell::new(ExpcWitnessAcc::default());
    let mut acc_guard = acc_cell.borrow_mut();
    let out = expc_bytes_inner(ck, f, raw, Some(&mut *acc_guard))?;
    drop(acc_guard);
    Ok((out, acc_cell.into_inner().finish()))
}

fn expc_is_supported_root(root_name: &str) -> bool {
    root_name.eq_ignore_ascii_case("ExpcService")
        || root_name.eq_ignore_ascii_case("CgmExpcService")
        || root_name.ends_with("ExpcService")
        || root_name.eq_ignore_ascii_case("expc")
}

fn expc_bytes_inner(
    ck: &Checker,
    f: &str,
    raw: &[u8],
    mut acc: Option<&mut ExpcWitnessAcc>,
) -> R<ExpcFileOut> {
    const WANT: &[&str] = &[
        "회답",
        "이유",
        "안건명",
        "안건번호",
        "법령해석일련번호",
        "해석례일련번호",
        "민원법령해석일련번호",
        "해석일자",
        "회신일자",
        "해석기관명",
    ];
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
    let text = match std::str::from_utf8(raw) {
        Ok(t) => t,
        Err(_) => {
            return Ok(ExpcFileOut {
                seen: false,
                skip: Some("비UTF-8 파일".into()),
                explicit_case: false,
                faults: vec![],
            })
        }
    };
    let opt = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let doc = match roxmltree::Document::parse_with_options(text, opt) {
        Ok(d) => d,
        Err(e) => {
            return Ok(ExpcFileOut {
                seen: false,
                skip: Some(format!("XML 파싱 실패: {e}")),
                explicit_case: false,
                faults: vec![],
            })
        }
    };
    let root = doc.root_element();
    if root.tag_name().namespace().is_some() || !expc_is_supported_root(root.tag_name().name()) {
        // 비지원 루트를 `seen` 으로 계상하면 비유권해석 XML 디렉터리가 경고 없이
        // `expc_seen=N, expc_faults=0` 통과처럼 보인다 (`INV-03`). unreadable 로 계상한다.
        return Ok(ExpcFileOut {
            seen: false,
            skip: Some(format!(
                "지원하지 않는 XML 루트: {}",
                root.tag_name().name()
            )),
            explicit_case: false,
            faults: vec![],
        });
    }

    let mut fields: HashMap<&str, String> = HashMap::new();
    for el in root.descendants().filter(|n| n.is_element()) {
        let tn = el.tag_name();
        if tn.namespace().is_some() {
            continue;
        }
        let Some(k) = WANT.iter().find(|w| **w == tn.name()) else {
            continue;
        };
        let raw_t = detc_elem_text(el);
        let t = strip(&raw_t);
        if !t.is_empty() {
            let e = fields.entry(k).or_default();
            e.push_str(t);
            e.push('\n');
        }
    }
    let fget = |k: &str| fields.get(k).map(|s| strip(s.as_str())).unwrap_or("");
    let hoedap = fget("회답");
    let iyu = fget("이유");
    if hoedap.is_empty() && iyu.is_empty() {
        // 검사할 권위 결론 섹션이 없는 파일은 본 것으로 계상하지 않는다 (`INV-03`).
        return Ok(ExpcFileOut {
            seen: false,
            skip: Some("회답·이유 없음".into()),
            explicit_case: false,
            faults: vec![],
        });
    }

    let explicit_case_opt = [
        "안건번호",
        "법령해석일련번호",
        "해석례일련번호",
        "민원법령해석일련번호",
    ]
    .iter()
    .map(|k| fget(k))
    .find(|v| !v.is_empty());
    let explicit_case = explicit_case_opt.is_some();
    let case = explicit_case_opt.unwrap_or_else(|| basename(f)).to_string();
    let decided = ymd(if !fget("해석일자").is_empty() {
        fget("해석일자")
    } else {
        fget("회신일자")
    });
    let org = fget("해석기관명").to_string();
    let title = fget("안건명");

    let init_admin = expc_unique_title_admin_law(title, ck, acc.as_deref_mut());
    let mut all_groups = Vec::new();
    if !hoedap.is_empty() {
        all_groups.extend(expc_targets_in_section(
            hoedap,
            ExpcSec::Hoedap,
            init_admin,
            ck,
            acc.as_deref_mut(),
        )?);
    }
    if all_groups.is_empty() && !expc_hoedap_is_affirm_valid(hoedap) && !iyu.is_empty() {
        all_groups.extend(expc_targets_in_section(
            iyu,
            ExpcSec::Iyu,
            init_admin,
            ck,
            acc.as_deref_mut(),
        )?);
    }

    // dedup 키에 `ruling` 을 포함해 같은 조문이라도 별도 판정(위임범위일탈·상위법령위반 등)은
    // 등장 순서와 무관하게 각각 방출한다 (디렉터리 간 dedup 키와 같은 기준, `INV-10`).
    let mut done: HashSet<(usize, Code, i64, Code, &'static str)> = HashSet::new();
    let mut emitted: HashSet<(usize, Code, i64, Code, &'static str)> = HashSet::new();
    let mut out: Vec<(usize, Obj)> = Vec::new();
    // 전체 조문(항·호 없음)을 부분보다 먼저 처리해, 전체와 부분이 함께 언급되면
    // 등장 순서와 무관하게 전체 1건으로 흡수한다 (`INV-10` 순서 대조). 전체가
    // 필터(삭제·문구 부재 등)로 탈락하면 부분은 종전대로 방출되며, 출력 순서는
    // 원래 등장 순서로 복원한다.
    let mut flat: Vec<(usize, &'static str, ExpcTarget)> = Vec::new();
    for (ruling, targets) in all_groups {
        for t in targets {
            flat.push((flat.len(), ruling, t));
        }
    }
    flat.sort_by_key(|(_, _, t)| !(t.para == 0 && t.item == Code::S(0)));
    for (seq, ruling, t) in flat {
        {
            let l = &ck.laws[t.law_idx];
            let key = (t.law_idx, t.code.clone(), t.para, t.item.clone(), ruling);
            let whole = (t.law_idx, t.code.clone(), 0, Code::S(0), ruling);
            if done.contains(&key) || emitted.contains(&key) || emitted.contains(&whole) {
                continue;
            }
            done.insert(key.clone());
            let arts_vec = match acc.as_deref_mut() {
                Some(a) => a.probe_arts(ck, &l.id, &t.code),
                None => ck.idx(&l.id).and_then(|m| m.get(&t.code)),
            };
            let arts: Vec<&Art> = arts_vec
                .map(|v| v.iter().filter(|a| !a.deleted).collect())
                .unwrap_or_default();
            if arts.is_empty() || detc_sub_gone(&arts, t.para, &t.item) {
                continue;
            }
            let body: String = arts.iter().map(|a| a.body.as_str()).collect();
            let present: Vec<String> = t
                .phrases
                .iter()
                .filter(|p| {
                    let k = phrase_key(p);
                    !k.is_empty() && body.contains(&k)
                })
                .cloned()
                .collect();
            if t.old && present.is_empty() {
                continue;
            }
            if t.partial && !t.phrases.is_empty() && present.is_empty() {
                continue;
            }

            // 동등 경계: 개정·전부개정·공포일이 해석일자와 같으면 해석 뒤 개정이 아니므로
            // `InForce` 로 분류하되, 세 축 모두 `amended` 에 그 날짜를 기록해 일관되게 남긴다.
            let mut amended = arts
                .iter()
                .map(|a| a.amend.clone())
                .max()
                .unwrap_or_default();
            let mut mark = "개정 표지";
            let base = ymd(&l.base_date);
            if clen(&base) == 8
                && base.as_str() > amended.as_str()
                && clen(&decided) == 8
                && base.as_str() >= decided.as_str()
            {
                amended = base.clone();
                mark = "전부개정·제정";
            }
            let prom = ymd(&l.prom_date);
            if clen(&prom) == 8
                && prom.as_str() > amended.as_str()
                && clen(&decided) == 8
                && prom.as_str() >= decided.as_str()
            {
                amended = prom.clone();
                mark = "공포·발령";
            }
            let after = clen(&decided) == 8 && !amended.is_empty() && amended > decided;

            let mut lab = artlabel(&t.code);
            if t.para != 0 {
                lab.push_str(&format!(" 제{}항", t.para));
            }
            if t.item != Code::S(0) {
                lab.push_str(&format!(" {}", itemlabel(&t.item)));
            }
            let josa = if lab.ends_with('항') { "이" } else { "가" };
            let extra = if t.old {
                " (구판 대상, 해석 인용 문구가 현행 조에 있음)"
            } else if !present.is_empty() {
                " (일부 대상, 해석 인용 문구가 현행 조에 있음)"
            } else {
                ""
            };
            let head_who = if org.is_empty() {
                format!("유권해석 {case}")
            } else {
                format!("{org} {case}")
            };
            let msg = if after && present.is_empty() {
                format!(
                    "{head_who} {ruling} 해석 대상 {lab}{josa} 현행 행정규칙에 존재하나 해석 {decided} 뒤 개정되었다 ({mark} {amended}){extra}"
                )
            } else {
                let note = if after {
                    format!("해석 {decided} 뒤 {mark} {amended}")
                } else if !decided.is_empty() {
                    format!("해석 {decided} 뒤 개정 표지 없음")
                } else {
                    "해석일자 없음, 해석 뒤 개정 여부 모름".to_string()
                };
                format!(
                    "{head_who} {ruling} 해석 대상 {lab}{josa} 현행 행정규칙 원문에 남아 있다 ({note}){extra}"
                )
            };

            emitted.insert(key);
            let present_val = Value::Array(present.into_iter().map(Value::String).collect());
            out.push((
                seq,
                obj(vec![
                    ("grade", s("M")),
                    (
                        "kind",
                        // 해석일자를 모르면 현행 잔존을 기계 판독 필드로 단정하지 않는다.
                        s(if clen(&decided) != 8 {
                            "expcConflictDateUnknown"
                        } else if after {
                            "expcConflictAmendedAfter"
                        } else {
                            "expcConflictInForce"
                        }),
                    ),
                    ("law", s(&l.id)),
                    ("law_name", s(&l.name)),
                    ("art", t.code.to_value()),
                    ("para", Value::Number(t.para.into())),
                    ("item", t.item.to_value()),
                    ("case", s(&case)),
                    ("org", s(&org)),
                    ("ruling", s(ruling)),
                    ("decided", s(&decided)),
                    ("amended", s(&amended)),
                    ("old_version", Value::Bool(t.old)),
                    ("partial", Value::Bool(t.partial)),
                    ("phrases_present", present_val),
                    ("unit", s(&t.unit)),
                    ("msg", s(&msg)),
                ]),
            ));
        }
    }
    out.sort_by_key(|(seq, _)| *seq);
    Ok(ExpcFileOut {
        seen: true,
        skip: None,
        explicit_case,
        faults: out.into_iter().map(|(_, f)| f).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compact_law, LawIn};

    fn mk_law(v: serde_json::Value) -> Law {
        let li: LawIn = serde_json::from_value(v).expect("valid LawIn");
        compact_law(li, "20261218", true).expect("compact_law")
    }

    fn sample_checker() -> Checker {
        let statute = mk_law(serde_json::json!({
            "id": "001000",
            "name": "가시험법",
            "kind": "법률",
            "doc": "eflaw",
            "effective": "20200101",
            "articles": [
                {"code": 10000, "text": "제10조(기준) 허가 기준은 대통령령으로 정한다."}
            ]
        }));
        let decree = mk_law(serde_json::json!({
            "id": "002000",
            "name": "가시험법 시행령",
            "kind": "대통령령",
            "doc": "eflaw",
            "effective": "20200101",
            "articles": [
                {"code": 3000, "text": "제3조(세부기준) 세부 절차는 고시로 정한다."},
                {"code": 15000, "text": "제15조(절차) 서류를 제출한다."}
            ]
        }));
        let ordinance = mk_law(serde_json::json!({
            "id": "003000",
            "name": "서울특별시 가시험 조례",
            "kind": "조례",
            "doc": "ordin",
            "effective": "20200101",
            "articles": [
                {"code": 4000, "text": "제4조(조례기준) 시장이 정한다."}
            ]
        }));
        let parent_gosi = mk_law(serde_json::json!({
            "id": "2100000100001",
            "name": "상위 기본고시",
            "kind": "고시",
            "doc": "admrul",
            "effective": "",
            "prom_date": "20210101",
            "articles": [
                {"code": 2000, "text": "제2조(위임) 세부 운영지침을 둘 수 있다."}
            ]
        }));
        let gosi = mk_law(serde_json::json!({
            "id": "2100000200001",
            "name": "가시험 고시",
            "kind": "고시",
            "doc": "admrul",
            "effective": "",
            "prom_date": "20230115",
            "articles": [
                {"code": 2000, "text": "제2조(대상) 신청 자격을 정한다."},
                {"code": 3000, "deleted": true, "text": "제3조 삭제 <2024. 1. 1.>"},
                {"code": 4000, "text": "제4조(절차) 추가 보증서를 내야 한다."},
                {
                    "code": 5000,
                    "text": "제5조(제한) ① 미납 전력이 있으면 신청을 거부한다. ② 별도 서류를 요구한다.",
                    "paras": [
                        {"no": 1, "text": "① 미납 전력이 있으면 신청을 거부한다."},
                        {"no": 2, "text": "② 별도 서류를 요구한다."}
                    ]
                },
                {
                    "code": 6000,
                    "text": "제6조(수수료) 가산 수수료를 부과한다. <개정 2026. 2. 1.>"
                }
            ]
        }));
        let hunryeong_prom_after = mk_law(serde_json::json!({
            "id": "2100000300001",
            "name": "나시험 훈령",
            "kind": "훈령",
            "doc": "admrul",
            "effective": "",
            "prom_date": "20260510",
            "articles": [
                {"code": 7000, "text": "제7조(제재) 등록을 취소할 수 있다."}
            ]
        }));
        let yegyu_jichim = mk_law(serde_json::json!({
            "id": "2100000400001",
            "name": "다시험 업무처리지침",
            "kind": "예규",
            "doc": "admrul",
            "effective": "",
            "prom_date": "20220101",
            "articles": [
                {"code": 8000, "text": "제8조(거부사유) 내부 심사기준 미달 시 반려한다."}
            ]
        }));
        let old_hist_gosi = mk_law(serde_json::json!({
            "id": "2100000900001",
            "name": "연혁 가시험 고시",
            "kind": "고시",
            "doc": "admrul",
            "old_version": true,
            "effective": "",
            "prom_date": "20190101",
            "articles": [
                {"code": 1000, "text": "제1조(구기준) 종전 기준이다."}
            ]
        }));
        Checker::new(
            vec![
                statute,
                decree,
                ordinance,
                parent_gosi,
                gosi,
                hunryeong_prom_after,
                yegyu_jichim,
                old_hist_gosi,
            ],
            "20261218".into(),
        )
    }

    #[test]
    fn m2s4_expc_positive_three_rulings_cgm_fallback_and_prom_date_inv10() {
        let ck = sample_checker();

        // 1) ExpcService: 위임범위일탈 (제5조 제1항 -> InForce, 같은 고시 제6조 -> Art.amend > decided 이므로 AmendedAfter)
        //    모법(가시험법 제10조) 및 상위 시행령(가시험법 시행령 제3조가 위임한 범위)은 자동 배제되어야 한다.
        let xml_deleg = r#"<ExpcService>
            <안건번호>25-0101</안건번호>
            <해석일자>20250601</해석일자>
            <해석기관명>법제처</해석기관명>
            <안건명>「가시험법」 제10조 관련(「가시험 고시」 제5조의 효력 등)</안건명>
            <질의요지>「가시험법 시행령」 제3조가 위임범위를 벗어나 무효인지?</질의요지>
            <회답>「가시험 고시」 제5조 제1항 및 같은 고시 제6조는 「가시험법」 제10조와 「가시험법 시행령」 제3조가 위임한 범위를 벗어나고, 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.</회답>
            <이유>상위법령의 위임한계를 일탈한 행정규칙은 효력이 없습니다.</이유>
        </ExpcService>"#;
        let (o1, w1) = expc_bytes_tracked(&ck, "expc_deleg.xml", xml_deleg.as_bytes()).unwrap();
        assert!(o1.seen && o1.skip.is_none());
        assert_eq!(o1.faults.len(), 2, "faults={:?}", o1.faults);
        assert_eq!(o1.faults[0]["grade"], "M");
        assert_eq!(o1.faults[0]["kind"], "expcConflictInForce");
        assert_eq!(o1.faults[0]["law"], "2100000200001");
        assert_eq!(o1.faults[0]["art"], 5000);
        assert_eq!(o1.faults[0]["para"], 1);
        assert_eq!(o1.faults[0]["case"], "25-0101");
        assert_eq!(o1.faults[0]["org"], "법제처");
        assert_eq!(o1.faults[0]["ruling"], "위임범위일탈");
        assert!(
            o1.faults[0]["msg"]
                .as_str()
                .unwrap()
                .contains("제5조 제1항이 현행 행정규칙 원문에 남아 있다"),
            "자연스러운 주격 조사('제1항이') 검증: {}",
            o1.faults[0]["msg"]
        );
        assert_eq!(o1.faults[1]["kind"], "expcConflictAmendedAfter");
        assert_eq!(o1.faults[1]["art"], 6000);
        assert_eq!(o1.faults[1]["amended"], "20260201");
        assert!(
            o1.faults[1]["msg"]
                .as_str()
                .unwrap()
                .contains("현행 행정규칙에 존재하나 해석 20250601 뒤 개정되었다"),
            "개정 후 미검증 본문에 대해 '원문에 남아 있다'고 단정하지 않아야 함: {}",
            o1.faults[1]["msg"]
        );
        assert!(w1.as_ref().unwrap().is_valid(&ck));

        // 2) CgmExpcService: `<안건번호>` 빈칸 -> `<법령해석일련번호>` 폴백, `<해석일자>` 빈칸 -> `<회신일자>` 폴백,
        //    `나시험 훈령` 은 조문 `<개정>` 표지가 없어도 `prom_date`("20260510" > "20250701")로 `expcConflictAmendedAfter` 판정!
        let xml_cgm = r#"<CgmExpcService>
            <법령해석일련번호>427999</법령해석일련번호>
            <안건번호></안건번호>
            <회신일자>2025. 7. 1.</회신일자>
            <해석기관명>국토교통부</해석기관명>
            <안건명>「나시험 훈령」 제7조 관련</안건명>
            <회답>이 사안의 경우 해당 훈령 제7조는 상위법령에 위반되어 적용할 수 없습니다.</회답>
            <관련법령>가시험법 제10조</관련법령>
        </CgmExpcService>"#;
        let (o2, w2) = expc_bytes_tracked(&ck, "427999.xml", xml_cgm.as_bytes()).unwrap();
        assert_eq!(o2.faults.len(), 1, "faults={:?}", o2.faults);
        assert_eq!(o2.faults[0]["case"], "427999");
        assert_eq!(o2.faults[0]["org"], "국토교통부");
        assert_eq!(o2.faults[0]["decided"], "20250701");
        assert_eq!(o2.faults[0]["ruling"], "상위법령위반");
        assert_eq!(o2.faults[0]["kind"], "expcConflictAmendedAfter");
        assert_eq!(o2.faults[0]["amended"], "20260510");
        assert!(o2.faults[0]["msg"]
            .as_str()
            .unwrap()
            .contains("공포·발령 20260510"));
        assert!(w2.as_ref().unwrap().is_valid(&ck));

        // 3) 대외적구속력부인 + `<회답>`에 조문 번호가 없을 때 `<이유>` 보충 추출 + 범위 전개(`제2조부터 제4조까지`, 삭제된 제3조 제외)
        let xml_nobind = r#"<ExpcService>
            <안건번호>25-0202</안건번호>
            <해석일자>20250815</해석일자>
            <해석기관명>법제처</해석기관명>
            <회답>이 사안의 경우 내부 지침만을 근거로 신청을 거부할 수 없습니다.</회답>
            <이유>「다시험 업무처리지침」 제8조는 행정기관 내부의 업무처리지침에 불과하여 대외적 구속력이 없으므로 국민에 대하여 신청을 거부할 수 없다. 또한 「가시험 고시」 제2조부터 제4조까지는 상위법령에 위반되어 효력이 없다.</이유>
        </ExpcService>"#;
        let (o3, w3) = expc_bytes_tracked(&ck, "nobind.xml", xml_nobind.as_bytes()).unwrap();
        assert_eq!(o3.faults.len(), 3, "faults={:?}", o3.faults);
        assert_eq!(o3.faults[0]["law"], "2100000400001");
        assert_eq!(o3.faults[0]["art"], 8000);
        assert_eq!(o3.faults[0]["ruling"], "대외적구속력부인");
        assert_eq!(o3.faults[0]["kind"], "expcConflictInForce");
        // 제2조부터 제4조까지 중 삭제된 제3조(3000)는 건너뛰고 2000, 4000만 나와야 함
        assert_eq!(o3.faults[1]["law"], "2100000200001");
        assert_eq!(o3.faults[1]["art"], 2000);
        assert_eq!(o3.faults[2]["law"], "2100000200001");
        assert_eq!(o3.faults[2]["art"], 4000);
        assert_eq!(w3.as_ref().unwrap().range_probes.len(), 1);
        assert!(w3.as_ref().unwrap().is_valid(&ck));

        // 4) 관형절 대상 주어('제5조가 정한 기준은 ...') + 미등록 모법('「미등록특별법」 제10조') 뒤 '같은 고시 제4조' 대용어 보존
        let xml_rel = r#"<ExpcService>
            <안건번호>25-0303</안건번호>
            <해석일자>20250901</해석일자>
            <해석기관명>법제처</해석기관명>
            <회답>상위고시인 「상위 기본고시」 제2조에 따라 정한 「가시험 고시」 제5조가 정한 기준은 「미등록특별법」 제10조에 위반되어 효력이 없고, 같은 고시 제4조도 법령의 위임 없이 추가 보증서를 요구하여 무효입니다.</회답>
        </ExpcService>"#;
        let xml_formal_tail = r#"<ExpcService>
            <안건번호>12-0381</안건번호>
            <해석일자>20250810</해석일자>
            <해석기관명>법제처</해석기관명>
            <회답>「가시험 고시」 제4조는 상위법령의 위임범위를 벗어난 것으로 보아 이에 근거하여 신청인의 권리를 제한할 수는 없다고 할 것입니다.</회답>
        </ExpcService>"#;
        let (o_ft, _) =
            expc_bytes_tracked(&ck, "formal_tail.xml", xml_formal_tail.as_bytes()).unwrap();
        assert_eq!(o_ft.faults.len(), 1);
        assert_eq!(o_ft.faults[0]["art"], 4000);
        assert_eq!(o_ft.faults[0]["ruling"], "위임범위일탈");

        let (o4, _) = expc_bytes_tracked(&ck, "rel.xml", xml_rel.as_bytes()).unwrap();
        let arts4: Vec<(String, i64)> = o4
            .faults
            .iter()
            .map(|f| {
                (
                    f["law"].as_str().unwrap().to_string(),
                    f["art"].as_i64().unwrap(),
                )
            })
            .collect();
        // 접두('상위고시인') 없이 후행 근거 표지('제2조가 위임한 범위')만으로 상위 행정규칙(`상위 기본고시` 제2조) 배제 격리 검증
        let xml_basis_after_only = r#"<ExpcService>
            <안건번호>25-0304</안건번호>
            <해석일자>20250902</해석일자>
            <해석기관명>법제처</해석기관명>
            <회답>「가시험 고시」 제5조는 「상위 기본고시」 제2조가 위임한 범위를 벗어나 효력이 없습니다.</회답>
        </ExpcService>"#;
        let (o_ba, _) =
            expc_bytes_tracked(&ck, "basis_after.xml", xml_basis_after_only.as_bytes()).unwrap();
        assert_eq!(
            o_ba.faults.len(),
            1,
            "상위 기본고시 제2조 누수 금지: {:?}",
            o_ba.faults
        );
        assert_eq!(o_ba.faults[0]["law"], "2100000200001");
        assert_eq!(o_ba.faults[0]["art"], 5000);

        assert_eq!(
            arts4,
            vec![
                ("2100000200001".to_string(), 5000),
                ("2100000200001".to_string(), 4000),
            ],
            "상위 기본고시 제2조와 미등록특별법 제10조는 배제되고 가시험 고시 제5조·제4조만 검출되어야 함: {:?}",
            o4.faults
        );
    }

    #[test]
    fn m2s4_expc_negative_isolation_jiruiyoji_hoedap_supremacy_and_traps_inv05_inv10() {
        let ck = sample_checker();

        // 음성 1: `<질의요지>`·`<관련법령>`에 무효·위반 문구가 있고 `<이유>`에 일반 법리('위임한계를 벗어나면 효력이 없다')와
        // 질의자 주장('질의자는 ... 무효라고 주장하나')이 있어도 `<회답>`이 적법·가능 긍정 결론이면 0건이어야 함 (실제 06-0022 함정)
        let neg_hoedap_valid = r#"<ExpcService>
            <안건번호>06-0022</안건번호>
            <해석일자>20250512</해석일자>
            <해석기관명>법제처</해석기관명>
            <안건명>「가시험 고시」 제5조 관련</안건명>
            <질의요지>「가시험 고시」 제5조는 상위법령의 위임범위를 벗어나 효력이 없는 무효인 규정인지?</질의요지>
            <회답>「가시험 고시」 제5조는 상위법령에 위반되지 아니하므로 신청을 거부할 수 있습니다.</회답>
            <이유>질의자는 「가시험 고시」 제5조가 법령의 위임 없이 권리를 제한하여 무효라고 주장하나, 이는 타당하지 않습니다. 참고로 「가시험 고시」 제2조는 법령의 위임 없이 신청 자격을 제한하여 효력이 없다. 그러나 이 사안의 「가시험 고시」 제5조는 위임범위를 벗어난다고 볼 수 없습니다.</이유>
            <관련법령>「가시험 고시」 제5조는 상위법령에 위반되어 무효이다.</관련법령>
        </ExpcService>"#;
        let (o1, _) = expc_bytes_tracked(&ck, "neg1.xml", neg_hoedap_valid.as_bytes()).unwrap();
        assert!(o1.faults.is_empty(), "양성 오탐 금지: {:?}", o1.faults);

        // 음성 2: 법률·시행령·조례만 충돌 대상으로 언급된 경우 행정규칙 교차 검증기는 0건이어야 함
        //         + `같은법시행령 제15조` 가 직전 행정규칙으로 오귀속되면 안 됨 (`92누12988` 함정 차단)
        let neg_non_admin = r#"<ExpcService>
            <안건번호>25-0401</안건번호>
            <해석일자>20250610</해석일자>
            <해석기관명>법제처</해석기관명>
            <회답>「가시험법 시행령」 제3조 및 「서울특별시 가시험 조례」 제4조는 모법인 「가시험법」 제10조의 위임범위를 벗어나 무효입니다.</회답>
        </ExpcService>"#;
        let (o2, _) = expc_bytes_tracked(&ck, "neg2.xml", neg_non_admin.as_bytes()).unwrap();
        assert!(
            o2.faults.is_empty(),
            "비행정규칙 오탐 금지: {:?}",
            o2.faults
        );

        let same_decree_trap = r#"<ExpcService>
            <안건번호>25-0402</안건번호>
            <해석일자>20250611</해석일자>
            <해석기관명>법제처</해석기관명>
            <회답>「가시험 고시」 제5조는 같은법시행령 제15조에 위반되어 효력이 없습니다.</회답>
        </ExpcService>"#;
        let (o2b, _) = expc_bytes_tracked(&ck, "trap.xml", same_decree_trap.as_bytes()).unwrap();
        assert_eq!(o2b.faults.len(), 1, "제15조 오귀속 금지: {:?}", o2b.faults);
        assert_eq!(o2b.faults[0]["art"], 5000);

        // 음성 3: 목적격(`제5조를 위반한 계약은 무효`), 가정적 한정해석(`해석한다면 ... 위반될 소지가 있으므로 ... 해석하여야`),
        //         미등록 복합 명칭(`공공 가시험 고시 제5조`, `「미등록 을 고시」 제5조 및 같은 고시 제6조`),
        //         연혁본(`old_version: true` 인 `연혁 가시험 고시 제1조`), 구판 인용문구 불일치(`구 「가시험 고시」 제5조 중 '존재하지 않는 옛 문구' 부분`),
        //         타 코퍼스 XML 루트(`<DetcService>`, `<PrecService>`) -> 모두 0건이어야 함
        for (tag, xml) in [
            (
                "accusative_contract",
                r#"<ExpcService><안건번호>25-0501</안건번호><해석일자>20250601</해석일자><회답>「가시험 고시」 제5조를 위반한 사법상 약정은 상위법령에 위반되어 무효입니다.</회답></ExpcService>"#,
            ),
            (
                "saving_interpretation",
                r#"<ExpcService><안건번호>25-0502</안건번호><해석일자>20250601</해석일자><회답>만일 「가시험 고시」 제5조를 모든 신청인에게 소급 적용하는 것으로 해석한다면 상위법령에 위반될 소지가 있으므로, 신규 신청인에게만 적용되는 것으로 한정하여 해석하여야 합니다.</회답></ExpcService>"#,
            ),
            (
                "unregistered_compound_and_unknown_bracket",
                r#"<ExpcService><안건번호>25-0503</안건번호><해석일자>20250601</해석일자><회답>공공 가시험 고시 제5조는 상위법령의 위임범위를 벗어나 무효입니다. 또한 「미등록 을 고시」 제5조 및 같은 고시 제6조는 상위법령에 위반되어 효력이 없습니다.</회답></ExpcService>"#,
            ),
            (
                "historical_old_version_law",
                r#"<ExpcService><안건번호>25-0504</안건번호><해석일자>20250601</해석일자><회답>「연혁 가시험 고시」 제1조는 상위법령의 위임범위를 벗어나 효력이 없습니다.</회답></ExpcService>"#,
            ),
            (
                "old_prefix_phrase_gone",
                r#"<ExpcService><안건번호>25-0505</안건번호><해석일자>20250601</해석일자><회답>구 「가시험 고시」 제5조 중 '이미 삭제되어 사라진 옛 문구' 부분은 상위법령에 위반되어 효력이 없습니다.</회답></ExpcService>"#,
            ),
            (
                "wrong_root_detc",
                r#"<DetcService><사건번호>2025헌마1</사건번호><주문>「가시험 고시」 제5조는 상위법령의 위임범위를 벗어나 무효이다.</주문><이유>「가시험 고시」 제5조는 법령의 위임 없이 권리를 제한하여 효력이 없다.</이유></DetcService>"#,
            ),
        ] {
            let (out, _) = expc_bytes_tracked(&ck, tag, xml.as_bytes()).unwrap();
            assert!(
                out.faults.is_empty(),
                "{tag} must emit 0 faults: {:?}",
                out.faults
            );
        }

        // 대조 양성: 구판(`구 「가시험 고시」`)이라도 인용 문구(`'미납 전력이 있으면 신청을 거부한다'`)가 현행 조문에 그대로 남아 있으면 검출!
        let pos_old_still_present = r#"<ExpcService>
            <안건번호>25-0506</안건번호>
            <해석일자>20250601</해석일자>
            <해석기관명>법제처</해석기관명>
            <회답>구 「가시험 고시」 제5조 제1항 중 '미납 전력이 있으면 신청을 거부한다' 부분은 법령의 위임 없이 신청을 거부하여 효력이 없습니다.</회답>
        </ExpcService>"#;
        let (o_old, _) =
            expc_bytes_tracked(&ck, "pos_old.xml", pos_old_still_present.as_bytes()).unwrap();
        assert_eq!(o_old.faults.len(), 1);
        assert_eq!(o_old.faults[0]["old_version"], true);
        assert_eq!(o_old.faults[0]["partial"], true);
        assert_eq!(
            o_old.faults[0]["phrases_present"],
            serde_json::json!(["미납 전력이 있으면 신청을 거부한다"])
        );
    }

    #[test]
    fn m2s4_expc_witness_invalidation_all_seven_axes_and_klaw_xml_admrul_shape_inv07_inv10() {
        let admrul_xml = |prom: &str, body: &str| {
            format!(
                r#"<AdmRulService>
                    <행정규칙기본정보>
                        <행정규칙ID>2100000777001</행정규칙ID>
                        <행정규칙명>실측 행정규칙 고시</행정규칙명>
                        <행정규칙종류>고시</행정규칙종류>
                        <공포일자>{prom}</공포일자>
                    </행정규칙기본정보>
                    <조문내용>{body}</조문내용>
                </AdmRulService>"#
            )
        };
        let parse_admrul = |prom: &str, body: &str| -> Law {
            let parsed = klaw_xml::parse_law_bytes(
                "2100000777001.xml",
                admrul_xml(prom, body).as_bytes(),
                false,
                None,
                false,
            )
            .expect("klaw-xml admrul parse");
            let mut v = serde_json::to_value(&parsed).unwrap();
            assert_eq!(v["effective"], "", "AdmRulService effective is empty");
            v["doc"] = serde_json::json!("admrul");
            mk_law(v)
        };

        let base_law = parse_admrul(
            "20240301",
            "제1조(목적) 목적을 정한다.\n제2조(의무) 법령 근거 없는 추가 의무를 부과한다.\n제4조(제재) 위반 시 제재한다.",
        );
        let ck_base = Checker::new(
            vec![Law::from_cached(base_law.to_cached())],
            "20261218".into(),
        );

        let expc_xml = r#"<ExpcService>
            <안건번호>25-0777</안건번호>
            <해석일자>20250601</해석일자>
            <해석기관명>법제처</해석기관명>
            <회답>「실측 행정규칙 고시」 제2조부터 제4조까지는 법령의 위임 없이 의무를 부과하여 효력이 없으며, 「추후신설 고시」 제1조도 위임범위를 벗어나 무효입니다.</회답>
        </ExpcService>"#;
        let (out0, wit0) =
            expc_bytes_tracked(&ck_base, "25-0777.xml", expc_xml.as_bytes()).unwrap();
        let wit = wit0.expect("witness must be produced");
        assert_eq!(out0.faults.len(), 2);
        assert_eq!(out0.faults[0]["kind"], "expcConflictInForce");
        assert!(wit.is_valid(&ck_base));

        // 1) prom_date 변경 -> 증인 즉시 무효화 및 재실행 시 AmendedAfter 전환 (`INV-04`, `INV-07`)
        let mut l_prom = Law::from_cached(base_law.to_cached());
        l_prom.prom_date = "20260701".into();
        let ck_prom = Checker::new(vec![l_prom], "20261218".into());
        assert!(
            !wit.is_valid(&ck_prom),
            "prom_date mutation must invalidate witness"
        );
        let (out_prom, _) =
            expc_bytes_tracked(&ck_prom, "25-0777.xml", expc_xml.as_bytes()).unwrap();
        assert_eq!(out_prom.faults[0]["kind"], "expcConflictAmendedAfter");

        // 2) base_date 변경 -> 증인 무효화
        let mut l_base = Law::from_cached(base_law.to_cached());
        l_base.base_date = "20260801".into();
        assert!(!wit.is_valid(&Checker::new(vec![l_base], "20261218".into())));

        // 3) id 변경 -> 증인 무효화
        let mut l_id = Law::from_cached(base_law.to_cached());
        l_id.id = "2100000777999".into();
        assert!(!wit.is_valid(&Checker::new(vec![l_id], "20261218".into())));

        // 4) kind 변경("고시" -> "대통령령") -> 증인 무효화
        let mut l_kind = Law::from_cached(base_law.to_cached());
        l_kind.kind = "대통령령".into();
        l_kind.doc = None;
        let ck_kind = Checker::new(vec![l_kind], "20261218".into());
        assert!(!wit.is_valid(&ck_kind));
        assert!(
            expc_bytes_tracked(&ck_kind, "25-0777.xml", expc_xml.as_bytes())
                .unwrap()
                .0
                .faults
                .is_empty()
        );

        // 5) doc 변경(Some("admrul") -> Some("ordin")) -> 증인 무효화
        let mut l_doc = Law::from_cached(base_law.to_cached());
        l_doc.doc = Some("ordin".into());
        assert!(!wit.is_valid(&Checker::new(vec![l_doc], "20261218".into())));

        // 6) old_version 변경(false -> true) -> 증인 무효화
        let mut l_old = Law::from_cached(base_law.to_cached());
        l_old.old_version = true;
        assert!(!wit.is_valid(&Checker::new(vec![l_old], "20261218".into())));

        // 7) 이전에 없던 `추후신설 고시` 등장(byname negative probe hit 전환) -> 증인 무효화
        let added_law = mk_law(serde_json::json!({
            "id": "2100000888001",
            "name": "추후신설 고시",
            "kind": "고시",
            "doc": "admrul",
            "prom_date": "20240101",
            "articles": [{"code": 1000, "text": "제1조(신설) 신설 조문이다."}]
        }));
        assert!(!wit.is_valid(&Checker::new(
            vec![Law::from_cached(base_law.to_cached()), added_law],
            "20261218".into()
        )));

        // 8) 조문 본문 변경(art_probes) -> 증인 무효화
        let l_body = parse_admrul(
            "20240301",
            "제1조(목적) 목적을 정한다.\n제2조(의무) 개정된 본문이다.\n제4조(제재) 위반 시 제재한다.",
        );
        assert!(!wit.is_valid(&Checker::new(vec![l_body], "20261218".into())));

        // 9) 범위 중간 조문(`제3조`) 신설(range_probes) -> 증인 무효화
        let l_mid = parse_admrul(
            "20240301",
            "제1조(목적) 목적을 정한다.\n제2조(의무) 법령 근거 없는 추가 의무를 부과한다.\n제3조(중간) 신설 중간 조문.\n제4조(제재) 위반 시 제재한다.",
        );
        let ck_mid = Checker::new(vec![l_mid], "20261218".into());
        assert!(
            !wit.is_valid(&ck_mid),
            "range_probes must detect new article 3"
        );
        let (out_mid, _) = expc_bytes_tracked(&ck_mid, "25-0777.xml", expc_xml.as_bytes()).unwrap();
        assert_eq!(out_mid.faults.len(), 3);
    }

    #[test]
    fn m2s4_expc_validnb_affirm_scope_date_equality_stats_and_unknown_date_inv03_inv05_inv10() {
        let ck = sample_checker();
        let iyu_conflict =
            "「가시험 고시」 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없다.";
        let wrap = |hoedap: &str, iyu: &str| {
            format!(
                "<ExpcService><안건번호>25-0901</안건번호><해석일자>20250601</해석일자>\
                 <해석기관명>법제처</해석기관명><회답>{hoedap}</회답><이유>{iyu}</이유></ExpcService>"
            )
        };

        // (1) INV-05: 효력과 무관한 일반 긍정(`가능합니다`·`타당합니다`)은 이유 폴백을 억제하지 않는다.
        for generic in ["재신청이 가능합니다.", "신청인의 주장은 타당합니다."]
        {
            let (o, _) =
                expc_bytes_tracked(&ck, "generic.xml", wrap(generic, iyu_conflict).as_bytes())
                    .unwrap();
            assert_eq!(
                o.faults.len(),
                1,
                "일반 긍정 억제 금지({generic}): {:?}",
                o.faults
            );
            assert_eq!(o.faults[0]["art"], 5000);
        }
        // 대조 음성: 효력에 묶인 긍정 결론이면 이유 폴백을 계속 억제한다.
        for affirm in [
            "「가시험 고시」 제5조는 적법합니다.",
            "「가시험 고시」 제5조는 상위법령에 위반되지 아니하므로 신청을 거부할 수 있습니다.",
            "「가시험 고시」 제5조는 효력이 있습니다.",
        ] {
            let (o, _) =
                expc_bytes_tracked(&ck, "affirm.xml", wrap(affirm, iyu_conflict).as_bytes())
                    .unwrap();
            assert!(
                o.faults.is_empty(),
                "효력 긍정 억제 유지({affirm}): {:?}",
                o.faults
            );
        }
        // 부정 가드: `적법하다고 볼 수 없습니다`는 긍정 결론이 아니다.
        let (o, _) = expc_bytes_tracked(
            &ck,
            "neg_guard.xml",
            wrap(
                "「가시험 고시」 제5조는 적법하다고 볼 수 없습니다.",
                iyu_conflict,
            )
            .as_bytes(),
        )
        .unwrap();
        assert_eq!(o.faults.len(), 1, "부정 가드: {:?}", o.faults);

        // (2) 날짜 동등 경계: 세 축(조문 개정 표지·prom_date·base_date) 모두
        //     decided == 날짜이면 InForce 이고 amended 에 그 날짜가 기록된다.
        let dated = |decided: &str, hoedap: &str| {
            format!(
                "<ExpcService><안건번호>25-0902</안건번호><해석일자>{decided}</해석일자>\
                 <해석기관명>법제처</해석기관명><회답>{hoedap}</회답></ExpcService>"
            )
        };
        let art6 = "「가시험 고시」 제6조는 법령의 위임 없이 수수료를 부과하여 효력이 없습니다.";
        let (o, _) =
            expc_bytes_tracked(&ck, "eq_amend.xml", dated("20260201", art6).as_bytes()).unwrap();
        assert_eq!(o.faults.len(), 1, "{:?}", o.faults);
        assert_eq!(o.faults[0]["kind"], "expcConflictInForce");
        assert_eq!(o.faults[0]["amended"], "20260201");
        // 경계 양쪽 대조: 하루 전 해석이면 AmendedAfter, 하루 뒤면 InForce.
        let (o, _) =
            expc_bytes_tracked(&ck, "before_amend.xml", dated("20260131", art6).as_bytes())
                .unwrap();
        assert_eq!(o.faults[0]["kind"], "expcConflictAmendedAfter");
        assert_eq!(o.faults[0]["amended"], "20260201");
        let (o, _) =
            expc_bytes_tracked(&ck, "after_amend.xml", dated("20260202", art6).as_bytes()).unwrap();
        assert_eq!(o.faults[0]["kind"], "expcConflictInForce");
        assert_eq!(o.faults[0]["amended"], "20260201");

        let hun7 = "「나시험 훈령」 제7조는 상위법령에 위반되어 적용할 수 없습니다.";
        let (o, _) =
            expc_bytes_tracked(&ck, "eq_prom.xml", dated("20260510", hun7).as_bytes()).unwrap();
        assert_eq!(o.faults.len(), 1, "{:?}", o.faults);
        assert_eq!(o.faults[0]["kind"], "expcConflictInForce");
        assert_eq!(o.faults[0]["amended"], "20260510");

        let base_law = mk_law(serde_json::json!({
            "id": "2100000500001",
            "name": "라시험 고시",
            "kind": "고시",
            "doc": "admrul",
            "effective": "",
            "prom_date": "20200101",
            "base_date": "20260301",
            "articles": [{"code": 9000, "text": "제9조(제한) 신청을 제한한다."}]
        }));
        let ck_base = Checker::new(vec![base_law], "20261218".into());
        let ra9 = "「라시험 고시」 제9조는 법령의 위임 없이 신청을 제한하여 효력이 없습니다.";
        let (o, _) =
            expc_bytes_tracked(&ck_base, "eq_base.xml", dated("20260301", ra9).as_bytes()).unwrap();
        assert_eq!(o.faults.len(), 1, "{:?}", o.faults);
        assert_eq!(o.faults[0]["kind"], "expcConflictInForce");
        assert_eq!(o.faults[0]["amended"], "20260301");

        // (3) INV-03 통계: 비지원 루트·빈 회답/이유는 seen 이 아니라 skip 사유와 함께 계상된다.
        let (o, _) = expc_bytes_tracked(
            &ck,
            "wrong_root.xml",
            "<DetcService><주문>무효이다.</주문></DetcService>".as_bytes(),
        )
        .unwrap();
        assert!(!o.seen && o.faults.is_empty());
        assert!(
            o.skip.as_deref().unwrap_or("").contains("DetcService"),
            "skip={:?}",
            o.skip
        );
        let (o, _) = expc_bytes_tracked(
            &ck,
            "empty.xml",
            "<ExpcService><안건번호>25-0903</안건번호></ExpcService>".as_bytes(),
        )
        .unwrap();
        assert!(!o.seen && o.faults.is_empty());
        assert!(o.skip.as_deref().unwrap_or("").contains("회답·이유 없음"));
        // 대조 양성: 지원 루트에 회답이 있으면 seen 으로 계상된다.
        let (o, _) =
            expc_bytes_tracked(&ck, "seen.xml", wrap("재신청이 가능합니다.", "").as_bytes())
                .unwrap();
        assert!(o.seen && o.skip.is_none() && o.faults.is_empty());

        // (4) 해석일자 미상: kind 로 현행 잔존을 단정하지 않는다.
        let no_date = format!(
            "<ExpcService><안건번호>25-0904</안건번호><해석기관명>법제처</해석기관명>\
             <회답>{art6}</회답></ExpcService>"
        );
        let (o, _) = expc_bytes_tracked(&ck, "no_date.xml", no_date.as_bytes()).unwrap();
        assert_eq!(o.faults.len(), 1, "{:?}", o.faults);
        assert_eq!(o.faults[0]["kind"], "expcConflictDateUnknown");
        assert_eq!(o.faults[0]["decided"], "");
        assert_eq!(o.faults[0]["amended"], "20260201");
        assert!(o.faults[0]["msg"]
            .as_str()
            .unwrap()
            .contains("해석일자 없음"));
    }

    #[test]
    fn m2s4_expc_validnb_r2_neg_guards_and_affirm_endings_inv05_inv10() {
        let ck = sample_checker();
        let iyu_art5 = "「가시험 고시」 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없다.";
        let iyu_art2 =
            "참고로 「가시험 고시」 제2조는 법령의 위임 없이 신청 자격을 제한하여 효력이 없다.";
        let wrap = |hoedap: &str, iyu: &str| {
            format!(
                "<ExpcService><안건번호>25-0910</안건번호><해석일자>20250601</해석일자>\
                 <해석기관명>법제처</해석기관명><회답>{hoedap}</회답><이유>{iyu}</이유></ExpcService>"
            )
        };

        // (1) validNB-1: 효력·적용·적법 부정 결론 회답이 긍정으로 오인되어 이유 폴백을 억제하면 안 된다.
        for neg_hoedap in [
            "「가시험 고시」 제5조는 효력이 있다고 볼 수 없습니다.",
            "「가시험 고시」 제5조는 효력이 있다고 보기 어렵습니다.",
            "「가시험 고시」 제5조는 효력이 있다고 보기는 어렵습니다.",
            "「가시험 고시」 제5조는 적용할 수 있다고 볼 수 없습니다.",
            "「가시험 고시」 제5조는 적용할 수 있다고 보기 어렵습니다.",
            "「가시험 고시」 제5조는 적용된다고 볼 수 없습니다.",
            "「가시험 고시」 제5조는 적용이 가능하다고 보기 어렵습니다.",
            "「가시험 고시」 제5조는 적법하다고 보기 어렵습니다.",
            "「가시험 고시」 제5조는 상위법령에 위반되지 않는다고 볼 수 없습니다.",
            "「가시험 고시」 제5조는 무효가 아니라고 볼 수 없습니다.",
        ] {
            let (o, _) =
                expc_bytes_tracked(&ck, "neg_r2.xml", wrap(neg_hoedap, iyu_art5).as_bytes())
                    .unwrap();
            assert_eq!(
                o.faults.len(),
                1,
                "부정 결론 회답 과억제 금지({neg_hoedap}): {:?}",
                o.faults
            );
            assert_eq!(o.faults[0]["art"], 5000);
        }

        // (2) validNB-2: 표준 법률 긍정 어미(무효가 아닙니다·위반되지 않았습니다·위반되지 아니하므로 등)는
        //     긍정 결론으로 인식해 이유의 타 조문 언급 오탐을 억제해야 한다.
        for affirm_hoedap in [
            "「가시험 고시」 제5조는 상위법령에 위반되지 아니하므로 무효가 아닙니다.",
            "「가시험 고시」 제5조는 상위법령에 위반되지 않았습니다.",
            "「가시험 고시」 제5조는 상위법령에 위반되지 아니하였습니다.",
            "「가시험 고시」 제5조는 상위법령에 위반하지 아니합니다.",
            "「가시험 고시」 제5조는 상위법령에 위반하지 않았습니다.",
            "「가시험 고시」 제5조는 무효가 아닙니다.",
            "「가시험 고시」 제5조는 위법이 아닙니다.",
            "「가시험 고시」 제5조는 효력이 없다고 보기 어렵습니다.",
            "「가시험 고시」 제5조는 무효라고 볼 수 없습니다.",
        ] {
            let (o, _) = expc_bytes_tracked(
                &ck,
                "affirm_r2.xml",
                wrap(affirm_hoedap, iyu_art2).as_bytes(),
            )
            .unwrap();
            assert!(
                o.faults.is_empty(),
                "표준 효력 긍정 어미 억제 필수({affirm_hoedap}): {:?}",
                o.faults
            );
        }

        // (3) 대조 양성: 역접(`위반되지 아니하나`)은 전체 긍정 결론이 아니므로 이유 폴백을 보존한다.
        let concessive = "「가시험 고시」 제2조는 상위법령에 위반되지 아니하나, 제5조에 따른 제한은 별도 검토가 필요합니다.";
        let (o, _) =
            expc_bytes_tracked(&ck, "concessive.xml", wrap(concessive, iyu_art5).as_bytes())
                .unwrap();
        assert_eq!(o.faults.len(), 1, "역접 과억제 금지: {:?}", o.faults);
        assert_eq!(o.faults[0]["art"], 5000);
    }

    #[test]
    fn m2s4_expc_validnb_r3_neg_guards_and_affirm_endings_inv05_inv10() {
        let ck = sample_checker();
        let iyu_art5 = "「가시험 고시」 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없다.";
        let iyu_art2 =
            "참고로 「가시험 고시」 제2조는 법령의 위임 없이 신청 자격을 제한하여 효력이 없다.";
        let wrap = |hoedap: &str, iyu: &str| {
            format!(
                "<ExpcService><안건번호>25-0911</안건번호><해석일자>20250601</해석일자>\
                 <해석기관명>법제처</해석기관명><회답>{hoedap}</회답><이유>{iyu}</이유></ExpcService>"
            )
        };

        // (1) validNB-1: `판단하기/단정하기 어렵`, `보기 곤란/힘듭` 방향 부정이 긍정으로 오인돼
        //     이유 폴백을 억제하면 안 된다 (INV-05 미탐 방지).
        for neg_hoedap in [
            "「가시험 고시」 제5조는 효력이 있다고 판단하기 어렵습니다.",
            "「가시험 고시」 제5조는 효력이 있다고 보기는 곤란합니다.",
            "「가시험 고시」 제5조는 효력이 있다고 보기 힘듭니다.",
            "「가시험 고시」 제5조는 적법하다고 판단하기 어렵습니다.",
            "「가시험 고시」 제5조는 적용할 수 있다고 단정하기 어렵습니다.",
            "「가시험 고시」 제5조는 상위법령에 위반되지 않는다고 판단하기 어렵습니다.",
            "「가시험 고시」 제5조는 유효하다고 단정하기 어렵습니다.",
            "「가시험 고시」 제5조는 제한할 수 있다고 판단하기 어렵습니다.",
            "「가시험 고시」 제5조는 적용된다고 보기는 곤란합니다.",
            "「가시험 고시」 제5조는 상위법령에 위반되지 않는다고 보기 힘듭니다.",
            // 새로 여는 긍정 어미의 대칭 가드: 긍정형 자체를 부정하는 결론도 억제하면 안 된다.
            "「가시험 고시」 제5조는 위법하지 않다고 단정하기 어렵습니다.",
            "「가시험 고시」 제5조는 적법한 것으로 보인다고 단정하기 어렵습니다.",
            "「가시험 고시」 제5조는 적용할 수 있는 것으로 보인다고 판단하기 어렵습니다.",
        ] {
            let (o, _) =
                expc_bytes_tracked(&ck, "neg_r3.xml", wrap(neg_hoedap, iyu_art5).as_bytes())
                    .unwrap();
            assert_eq!(
                o.faults.len(),
                1,
                "부정 결론 회답 과억제 금지({neg_hoedap}): {:?}",
                o.faults
            );
            assert_eq!(o.faults[0]["art"], 5000);
        }

        // (2) validNB-2: 이중부정·효력 긍정 어미를 긍정 결론으로 인식해 이유의 타 조문
        //     언급 오탐을 억제해야 한다 (INV-05 정밀도).
        for affirm_hoedap in [
            "「가시험 고시」 제5조는 위법하다고 볼 수 없습니다.",
            "「가시험 고시」 제5조는 효력이 없다고 단정할 수 없습니다.",
            "「가시험 고시」 제5조는 무효라고 단정하기 어렵습니다.",
            "「가시험 고시」 제5조는 효력이 없다고 보기 힘듭니다.",
            "「가시험 고시」 제5조는 적법한 것으로 보입니다.",
            "「가시험 고시」 제5조는 유효한 것으로 판단됩니다.",
            "「가시험 고시」 제5조는 적용할 수 있는 것으로 보입니다.",
            "「가시험 고시」 제5조는 위법하지 않습니다.",
            "「가시험 고시」 제5조는 불법이라고 볼 수 없습니다.",
            "「가시험 고시」 제5조는 무효라고 인정할 수 없습니다.",
            "「가시험 고시」 제5조는 효력이 없다고 판단하기 어렵습니다.",
            "「가시험 고시」 제5조는 적법한 것으로 판단됩니다.",
            "「가시험 고시」 제5조는 효력이 있는 것으로 보입니다.",
            "「가시험 고시」 제5조는 제한할 수 있는 것으로 보입니다.",
            "「가시험 고시」 제5조는 위법하지 않은 것으로 보입니다.",
        ] {
            let (o, _) = expc_bytes_tracked(
                &ck,
                "affirm_r3.xml",
                wrap(affirm_hoedap, iyu_art2).as_bytes(),
            )
            .unwrap();
            assert!(
                o.faults.is_empty(),
                "효력 긍정 어미 억제 필수({affirm_hoedap}): {:?}",
                o.faults
            );
        }
    }

    #[test]
    fn m2s4_expc_validnb_r4_dedup_order_and_adversative_neg_inv05_inv10() {
        let ck = sample_checker();
        let wrap = |hoedap: &str, iyu: &str| {
            format!(
                "<ExpcService><안건번호>25-0912</안건번호><해석일자>20250601</해석일자>\
                 <해석기관명>법제처</해석기관명><회답>{hoedap}</회답><이유>{iyu}</이유></ExpcService>"
            )
        };

        // (1) validNB-1: 전체 조문(제5조)과 부분(제5조 제1항)이 같은 문장에 함께 나오면
        //     순서와 무관하게 전체 1건으로 흡수되어야 한다 (INV-10 순서 대조).
        for hoedap in [
            "「가시험 고시」 제5조 및 같은 고시 제5조 제1항은 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            "「가시험 고시」 제5조 제1항 및 같은 고시 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
        ] {
            let (o, _) =
                expc_bytes_tracked(&ck, "dedup_order.xml", wrap(hoedap, "").as_bytes()).unwrap();
            assert_eq!(
                o.faults.len(),
                1,
                "dedup 순서 의존 금지({hoedap}): {:?}",
                o.faults
            );
            assert_eq!(o.faults[0]["art"], 5000);
            assert_eq!(o.faults[0]["para"], 0);
        }
        // 대조: 부분만 나오면 부분 1건이 그대로 방출된다.
        let (o, _) = expc_bytes_tracked(
            &ck,
            "dedup_part_only.xml",
            wrap(
                "「가시험 고시」 제5조 제1항은 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
                "",
            )
            .as_bytes(),
        )
        .unwrap();
        assert_eq!(o.faults.len(), 1, "부분 단독 보존: {:?}", o.faults);
        assert_eq!(o.faults[0]["para"], 1);

        // (2) validNB-2: 부정 결론 뒤 역접으로 이어지는 독립 긍정 판정은
        //     부정 가드에 문장 전체가 억제되어 침묵 탈락하면 안 된다 (INV-05 과잉 억제).
        for hoedap in [
            "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            "「가시험 고시」 제5조는 상위법령에 위반되지 않으나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            "「가시험 고시」 제5조는 무효라고 볼 수 없으나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
        ] {
            let (o, _) =
                expc_bytes_tracked(&ck, "adversative.xml", wrap(hoedap, "").as_bytes()).unwrap();
            assert_eq!(
                o.faults.len(),
                1,
                "역접 혼합 침묵 탈락 금지({hoedap}): {:?}",
                o.faults
            );
            assert_eq!(o.faults[0]["art"], 5000);
            assert_eq!(o.faults[0]["ruling"], "위임범위일탈");
        }
        // 이유 섹션의 역접 혼합 문장도 동일하게 방출된다.
        let (o, _) = expc_bytes_tracked(
            &ck,
            "adversative_iyu.xml",
            wrap(
                "별도 검토가 필요합니다.",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            )
            .as_bytes(),
        )
        .unwrap();
        assert_eq!(o.faults.len(), 1, "이유 역접 혼합: {:?}", o.faults);
        assert_eq!(o.faults[0]["art"], 5000);

        // 대조 음성 1: 부정 단독 결론은 종전대로 억제되고 이유 폴백도 막는다.
        let iyu_art5 = "「가시험 고시」 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없다.";
        let (o, _) = expc_bytes_tracked(
            &ck,
            "neg_only.xml",
            wrap(
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다.",
                iyu_art5,
            )
            .as_bytes(),
        )
        .unwrap();
        assert!(o.faults.is_empty(), "부정 단독 억제 유지: {:?}", o.faults);

        // 대조 음성 2: 역접 뒤 꼬리 자체가 부정 결론이면 방출하지 않는다.
        let (o, _) = expc_bytes_tracked(
            &ck,
            "adversative_neg_tail.xml",
            wrap(
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나, 법령의 위임 없이 신청권을 제한하여 효력이 없다고 볼 수 없습니다.",
                "",
            )
            .as_bytes(),
        )
        .unwrap();
        assert!(
            o.faults.is_empty(),
            "역접 뒤 부정 꼬리 억제 유지: {:?}",
            o.faults
        );

        // 대조 음성 3: 질의자 주장 함정은 역접 뒤 긍정 꼬리가 있어도 격리를 유지한다.
        let (o, _) = expc_bytes_tracked(
            &ck,
            "claim_trap.xml",
            wrap(
                "질의자는 「가시험 고시」 제5조가 상위법령에 위반되지 아니하나 법령의 위임 없이 신청권을 제한하여 효력이 없다고 주장하나, 이는 타당하지 않습니다.",
                "",
            )
            .as_bytes(),
        )
        .unwrap();
        assert!(o.faults.is_empty(), "질의자 주장 격리 유지: {:?}", o.faults);
    }

    #[test]
    fn m2s4_expc_validnb_r5_adversative_suffix_scope_and_sentence_carry_inv05_inv10() {
        let ck = sample_checker();
        let wrap = |hoedap: &str, iyu: &str| {
            format!(
                "<ExpcService><안건번호>25-0913</안건번호><해석일자>20250601</해석일자>\
                 <해석기관명>법제처</해석기관명><회답>{hoedap}</회답><이유>{iyu}</이유></ExpcService>"
            )
        };
        let emit = |name: &str, hoedap: &str, iyu: &str| {
            let (o, _) = expc_bytes_tracked(&ck, name, wrap(hoedap, iyu).as_bytes()).unwrap();
            o
        };

        // (1) validNB-1 + validNB-3: 역접 연결 어미 전수(EXPC_ADVERSATIVE_SUFFIXES)를 표로 고정한다.
        //     어미를 하나라도 빼면 그 행이 0건이 되어 FAIL 한다. `아니하더라도`·`아니하되` 포함 21종.
        const SUFFIX_CASES: &[(&str, &str)] = &[
            (
                "함에도 불구하고",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니함에도 불구하고 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "음에도 불구하고",
                "「가시험 고시」 제5조는 상위법령에 위반되지 않음에도 불구하고 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "에도 불구하고",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니에도 불구하고 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "하면서도",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하면서도 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "습니다만",
                "「가시험 고시」 제5조는 상위법령에 위반되지 않습니다만 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "합니다만",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다만 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "하면서",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하면서 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "하지만",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하지만 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "하더라도",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하더라도 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "하되",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하되 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "더라도",
                "「가시험 고시」 제5조는 상위법령에 위반되지 않더라도 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "하나",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "하고",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하고 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "하며",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하며 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "으나",
                "「가시험 고시」 제5조는 상위법령에 위반되지 않으나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "지만",
                "「가시험 고시」 제5조는 상위법령에 위반되지 않지만 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "우나",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니우나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "면서",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니면서 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "나",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "고",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니고 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
            (
                "며",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니며 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
        ];
        {
            let mut tested: Vec<&str> = SUFFIX_CASES.iter().map(|(s, _)| *s).collect();
            let mut declared: Vec<&str> = EXPC_ADVERSATIVE_SUFFIXES.to_vec();
            tested.sort_unstable();
            declared.sort_unstable();
            assert_eq!(
                tested, declared,
                "표 기반 대조가 EXPC_ADVERSATIVE_SUFFIXES 전 항목을 덮어야 한다"
            );
        }
        for (suffix, hoedap) in SUFFIX_CASES {
            let o = emit("suffix.xml", hoedap, "");
            assert_eq!(
                o.faults.len(),
                1,
                "역접 어미 {suffix} 방출 실패: {:?}",
                o.faults
            );
            assert_eq!(o.faults[0]["art"], 5000, "역접 어미 {suffix}");
            assert_eq!(o.faults[0]["ruling"], "위임범위일탈", "역접 어미 {suffix}");
        }

        // (2) validNB-3: TRAP_MARKERS(만약·만일·소극 등)가 있는 문장은 역접 꼬리가 있어도 억제한다.
        //     TRAP 검사를 끄면 아래 문장들이 1건을 방출해 FAIL 한다.
        for hoedap in [
            "만약 「가시험 고시」 제5조는 상위법령에 위반되지 아니하나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            "만일 「가시험 고시」 제5조는 상위법령에 위반되지 아니하나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다(소극).",
        ] {
            let o = emit("trap_r5.xml", hoedap, "");
            assert!(
                o.faults.is_empty(),
                "TRAP 마커 문장 억제 유지({hoedap}): {:?}",
                o.faults
            );
        }

        // (3) validNB-3: seg_end 절단(역접 꼬리 안의 후행 부정 결론 앞까지만 평가) 양성/음성 대조.
        //     절단을 빼면 음성 문장이 1건을 방출해 FAIL 한다.
        let o = emit(
            "seg_end_pos.xml",
            "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            "",
        );
        assert_eq!(o.faults.len(), 1, "seg_end 양성 대조: {:?}", o.faults);
        assert_eq!(o.faults[0]["art"], 5000);
        let o = emit(
            "seg_end_neg.xml",
            "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나 위반된다고 볼 수 없는 사정이 있고, 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            "",
        );
        assert!(
            o.faults.is_empty(),
            "seg_end 절단 유지(후행 부정 결론 뒤 결론 미평가): {:?}",
            o.faults
        );

        // (4) validNB-2: 역접 꼬리 판정의 대상 귀속을 꼬리 절 범위로 한정한다 — 반례 4종.
        for (practice, hoedap, art, para) in [
            (
                "same_jo_para2",
                "「가시험 고시」 제5조 제1항은 상위법령에 위반되지 아니하나, 같은 조 제2항은 법령의 위임 없이 효력이 없습니다.",
                5000,
                2,
            ),
            (
                "i_gosi_art4",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나, 이 고시 제4조는 법령의 위임 없이 효력이 없습니다.",
                4000,
                0,
            ),
            (
                "bare_art4",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나, 제4조는 법령의 위임 없이 효력이 없습니다.",
                4000,
                0,
            ),
            (
                "anihago_same_gosi_art4",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하고, 같은 고시 제4조는 법령의 위임 없이 효력이 없습니다.",
                4000,
                0,
            ),
        ] {
            let o = emit("scope_r5.xml", hoedap, "");
            assert_eq!(
                o.faults.len(),
                1,
                "{practice} 대상 귀속 1건이어야 함: {:?}",
                o.faults
            );
            assert_eq!(o.faults[0]["art"], art, "{practice}");
            assert_eq!(o.faults[0]["para"], para, "{practice}");
            assert_eq!(o.faults[0]["ruling"], "위임범위일탈", "{practice}");
        }
        // 기존 대조 정상 유지: 같은 고시·해당 고시·「가시험 고시」 명시.
        for hoedap in [
            "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나, 같은 고시 제4조는 법령의 위임 없이 효력이 없습니다.",
            "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나, 해당 고시 제4조는 법령의 위임 없이 효력이 없습니다.",
            "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나, 「가시험 고시」 제4조는 법령의 위임 없이 효력이 없습니다.",
        ] {
            let o = emit("scope_ctrl.xml", hoedap, "");
            assert_eq!(o.faults.len(), 1, "기존 대조 정상({hoedap}): {:?}", o.faults);
            assert_eq!(o.faults[0]["art"], 4000);
        }

        // (5) validNB-2 lookahead 확장: 역접 어미 뒤 `같은 조`·`제N항`·`이 고시`·맨 조문 참조에서 문장을 분리한다.
        //     lookahead 토큰을 빼면 분리되지 않아 FAIL 한다.
        for (text, tail) in [
            (
                "「가시험 고시」 제5조 제1항은 상위법령에 위반되지 아니하나, 같은 조 제2항은 법령의 위임 없이 효력이 없습니다.",
                "같은 조 제2항은 법령의 위임 없이 효력이 없습니다",
            ),
            (
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나, 제2항은 법령의 위임 없이 효력이 없습니다.",
                "제2항은 법령의 위임 없이 효력이 없습니다",
            ),
            (
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나, 이 고시 제4조는 법령의 위임 없이 효력이 없습니다.",
                "이 고시 제4조는 법령의 위임 없이 효력이 없습니다",
            ),
            (
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나, 제4조는 법령의 위임 없이 효력이 없습니다.",
                "제4조는 법령의 위임 없이 효력이 없습니다",
            ),
        ] {
            let sents = expc_split_sents(text);
            assert_eq!(sents.len(), 2, "역접 lookahead 분리 실패({text}): {sents:?}");
            assert_eq!(sents[1], tail, "역접 lookahead 꼬리 문장({text})");
        }

        // (6) validNB-4: 문장 경계(마침표·세미콜론) 뒤 역접 절 대상 귀속 — 그러나·다만·이유 섹션·`; 제4조는` 변형.
        for (practice, hoedap, iyu, art) in [
            (
                "geureona_boundary",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. 그러나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
                "",
                5000,
            ),
            (
                "daman_boundary",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. 다만 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
                "",
                5000,
            ),
            (
                "iyu_boundary",
                "별도 검토가 필요합니다.",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. 그러나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
                5000,
            ),
            (
                "semi_bare_art",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나; 제4조는 법령의 위임 없이 효력이 없습니다.",
                "",
                4000,
            ),
            (
                "semi_same_gosi",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나; 같은 고시 제4조는 법령의 위임 없이 효력이 없습니다.",
                "",
                4000,
            ),
        ] {
            let o = emit("carry_r5.xml", hoedap, iyu);
            assert_eq!(
                o.faults.len(),
                1,
                "{practice} 문장 경계 역접 이어받기 1건이어야 함: {:?}",
                o.faults
            );
            assert_eq!(o.faults[0]["art"], art, "{practice}");
            assert_eq!(o.faults[0]["ruling"], "위임범위일탈", "{practice}");
        }
        // 대조 음성: 역접 부사 없이 새로 시작하는 문장에는 직전 부정 결론 대상을 이어받지 않는다.
        let o = emit(
            "carry_neg_plain.xml",
            "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            "",
        );
        assert!(
            o.faults.is_empty(),
            "역접 부사 없는 새 문장 이어받기 금지: {:?}",
            o.faults
        );
        // 대조 음성: 부정 단독 결론(이유 폴백 억제)은 종전대로 0건.
        let o = emit(
            "carry_neg_only.xml",
            "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다.",
            "「가시험 고시」 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없다.",
        );
        assert!(o.faults.is_empty(), "부정 단독 억제 유지: {:?}", o.faults);
    }
    #[test]
    fn m2s4_expc_validnb_r6_carry_subject_clause_ruling_and_judgment_endings_inv05_inv10() {
        let ck = sample_checker();
        let wrap = |hoedap: &str, iyu: &str| {
            format!(
                "<ExpcService><안건번호>25-0914</안건번호><해석일자>20250601</해석일자>\
                 <해석기관명>법제처</해석기관명><회답>{hoedap}</회답><이유>{iyu}</이유></ExpcService>"
            )
        };
        let emit = |name: &str, hoedap: &str, iyu: &str| -> ExpcFileOut {
            expc_bytes_tracked(&ck, name, wrap(hoedap, iyu).as_bytes())
                .unwrap()
                .0
        };
        let iyu_art5 = "「가시험 고시」 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없다.";

        // (1) validNB-1: 문장 경계 역접 이어받기는 대상 표지(괄호 명칭·조문 번호·명시 주어)가 없는
        //     생략 문장에만 적용한다. 명시 타대상이 있는 역접 문장은 직전 부정 문장 대상을 이어받지 않고,
        //     질의자 주장 함정 문장은 부정 이어받기 시드(neg_carry)가 되지 않는다.
        for (practice, hoedap) in [
            (
                "unregistered_gosi_tail",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. 그러나 「미등록 고시」 제4조는 법령의 위임 없이 효력이 없습니다.",
            ),
            (
                "statute_tail",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. 그러나 「가시험법」 제10조에 위반되어 효력이 없습니다.",
            ),
            (
                "daman_unregistered_tail",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. 다만 「미등록 고시」 제4조는 법령의 위임 없이 효력이 없습니다.",
            ),
            (
                "ordinance_tail",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. 그러나 「서울특별시 가시험 조례」 제4조는 법령의 위임 없이 효력이 없습니다.",
            ),
            (
                "unbracketed_other_gosi",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. 그러나 다른 고시 제4조는 법령의 위임 없이 효력이 없습니다.",
            ),
            (
                "unbracketed_statute",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. 그러나 가시험법 제10조에 위반되어 효력이 없습니다.",
            ),
            (
                "unbracketed_other_law",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. 그러나 다른 법률 제10조에 위반되어 효력이 없습니다.",
            ),
            (
                "claim_guard_seed",
                "질의자는 「가시험 고시」 제5조는 상위법령에 위반되지 아니한다고 주장합니다. 그러나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
        ] {
            let o = emit("r6_carry_neg.xml", hoedap, "");
            assert!(
                o.faults.is_empty(),
                "{practice} 표지 있는 역접 문장 이어받기 금지: {:?}",
                o.faults
            );
        }
        // 대조 양성: 표지 없는 생략 문장은 종전대로 이어받고, 역접 부사 뒤 맨 조문(`그러나 제4조는`)도 유지.
        for (practice, hoedap, art) in [
            (
                "geureona_elliptical",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. 그러나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
                5000,
            ),
            (
                "daman_elliptical",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. 다만 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
                5000,
            ),
            (
                "geureona_bare_art",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. 그러나 제4조는 법령의 위임 없이 효력이 없습니다.",
                4000,
            ),
        ] {
            let o = emit("r6_carry_pos.xml", hoedap, "");
            assert_eq!(
                o.faults.len(),
                1,
                "{practice} 역접 이어받기 유지: {:?}",
                o.faults
            );
            assert_eq!(o.faults[0]["law"], "2100000200001", "{practice}");
            assert_eq!(o.faults[0]["art"], art, "{practice}");
            assert_eq!(o.faults[0]["ruling"], "위임범위일탈", "{practice}");
        }
        // 대조 음성: 역접 부사도 대상 표지도 없는 새 문장은 이어받지 않는다.
        let o = emit(
            "r6_carry_plain.xml",
            "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            "",
        );
        assert!(
            o.faults.is_empty(),
            "역접 부사 없는 새 문장 이어받기 금지: {:?}",
            o.faults
        );

        // (2) validNB-2: 역접 꼬리 절에 명시 주어(`다른 고시 제4조는`·`다른 훈령 제4조는`)가 있는데
        //     대상 귀속에 실패하면 역접 앞 공통 주어로 폴백하지 않는다.
        for (practice, hoedap) in [
            (
                "tail_other_gosi",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나, 다른 고시 제4조는 법령의 위임 없이 효력이 없습니다.",
            ),
            (
                "tail_other_hunryeong",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나, 다른 훈령 제4조는 법령의 위임 없이 효력이 없습니다.",
            ),
            (
                "tail_other_gosi_particle_e",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나, 다른 고시 제4조에서 정한 기준을 법령의 위임 없이 적용하여 효력이 없습니다.",
            ),
            (
                "tail_other_gosi_hadorado",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하더라도, 다른 고시 제4조는 법령의 위임 없이 효력이 없습니다.",
            ),
            (
                "tail_bare_art_subject",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하더라도, 검토 대상 제4조는 법령의 위임 없이 효력이 없습니다.",
            ),
            (
                "tail_unregistered_bracket_hadorado",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하더라도, 「미등록 고시」 제4조는 법령의 위임 없이 효력이 없습니다.",
            ),
            (
                "tail_unregistered_bracket_no_art",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하더라도, 「미등록 고시」는 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
            ),
        ] {
            let o = emit("r6_scope_neg.xml", hoedap, "");
            assert!(
                o.faults.is_empty(),
                "{practice} 명시 주어 꼬리 공통 주어 폴백 금지: {:?}",
                o.faults
            );
        }
        // 대조 양성: 꼬리 절에 대상이 전혀 없으면 공통 주어, 상위법령 인용·다른 조문 명시는 종전대로.
        for (practice, hoedap, art, para, ruling) in [
            (
                "common_subject",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나, 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
                5000,
                0,
                "위임범위일탈",
            ),
            (
                "tail_superior_citation",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나, 법 제10조에 위반되어 효력이 없습니다.",
                5000,
                0,
                "상위법령위반",
            ),
            (
                "tail_same_jo_para2",
                "「가시험 고시」 제5조 제1항은 상위법령에 위반되지 아니하나, 같은 조 제2항은 법령의 위임 없이 효력이 없습니다.",
                5000,
                2,
                "위임범위일탈",
            ),
        ] {
            let o = emit("r6_scope_pos.xml", hoedap, "");
            assert_eq!(o.faults.len(), 1, "{practice} 대조 유지: {:?}", o.faults);
            assert_eq!(o.faults[0]["art"], art, "{practice}");
            assert_eq!(o.faults[0]["para"], para, "{practice}");
            assert_eq!(o.faults[0]["ruling"], ruling, "{practice}");
        }

        // (3) validNB-3: 파일 내 dedup 키가 `ruling` 을 포함해 같은 조문의 별도 판정은
        //     등장 순서와 무관하게 각각 방출되고 원래 순서가 보존된다.
        let deleg5 = "「가시험 고시」 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.";
        let superior5 = "「가시험 고시」 제5조는 상위법령에 위반되어 효력이 없습니다.";
        for (practice, hoedap, expected) in [
            (
                "deleg_then_superior",
                format!("{deleg5} {superior5}"),
                ["위임범위일탈", "상위법령위반"],
            ),
            (
                "superior_then_deleg",
                format!("{superior5} {deleg5}"),
                ["상위법령위반", "위임범위일탈"],
            ),
        ] {
            let o = emit("r6_dedup_ruling.xml", &hoedap, "");
            let got: Vec<&str> = o
                .faults
                .iter()
                .map(|f| f["ruling"].as_str().unwrap())
                .collect();
            assert_eq!(
                got, expected,
                "{practice} 별도 ruling 순서 보존: {:?}",
                o.faults
            );
            assert!(o.faults.iter().all(|f| f["art"] == 5000), "{practice}");
        }
        // 대조: 같은 조문·같은 ruling 중복은 종전대로 1건으로 접힌다.
        let o = emit(
            "r6_dedup_same.xml",
            &format!("{deleg5} 「가시험 고시」 제5조는 법령의 위임 없이 효력이 없습니다."),
            "",
        );
        assert_eq!(
            o.faults.len(),
            1,
            "같은 조문·같은 ruling dedup 유지: {:?}",
            o.faults
        );
        assert_eq!(o.faults[0]["ruling"], "위임범위일탈");

        // (4) validNB-4: 종결 어미 `...라고/다고 판단됩니다` 대칭.
        //     (a) 충돌 결론 미탐 해소 — 판단·보임 종결어미도 충돌로 인식한다.
        for (practice, hoedap, law, art, ruling) in [
            (
                "deleg_judged_none",
                "「가시험 고시」 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없다고 판단됩니다.",
                "2100000200001",
                5000,
                "위임범위일탈",
            ),
            (
                "deleg_judged_void",
                "「가시험 고시」 제4조는 위임범위를 벗어나 무효라고 판단됩니다.",
                "2100000200001",
                4000,
                "위임범위일탈",
            ),
            (
                "superior_judged",
                "「나시험 훈령」 제7조는 상위법령에 위반된다고 판단됩니다.",
                "2100000300001",
                7000,
                "상위법령위반",
            ),
            (
                "deleg_judged_plain",
                "「가시험 고시」 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없다고 판단된다.",
                "2100000200001",
                5000,
                "위임범위일탈",
            ),
            (
                "deleg_seen_none",
                "「가시험 고시」 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없다고 보입니다.",
                "2100000200001",
                5000,
                "위임범위일탈",
            ),
        ] {
            let o = emit("r6_judge_conflict.xml", hoedap, "");
            assert_eq!(o.faults.len(), 1, "{practice} 판단 종결어미 충돌 인식: {:?}", o.faults);
            assert_eq!(o.faults[0]["law"], law, "{practice}");
            assert_eq!(o.faults[0]["art"], art, "{practice}");
            assert_eq!(o.faults[0]["ruling"], ruling, "{practice}");
        }
        // 대조: 같은 내용의 `...습니다` 결론도 동일하게 1건.
        for (hoedap, art, ruling) in [
            (
                "「가시험 고시」 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없습니다.",
                5000,
                "위임범위일탈",
            ),
            (
                "「나시험 훈령」 제7조는 상위법령에 위반되어 효력이 없습니다.",
                7000,
                "상위법령위반",
            ),
        ] {
            let o = emit("r6_judge_control.xml", hoedap, "");
            assert_eq!(
                o.faults.len(),
                1,
                "대조 결론 유지({hoedap}): {:?}",
                o.faults
            );
            assert_eq!(o.faults[0]["art"], art);
            assert_eq!(o.faults[0]["ruling"], ruling);
        }
        //     (b) 긍정 결론 인식 — `아니라고 판단됩니다`도 이유 폴백을 억제한다.
        for affirm in [
            "「가시험 고시」 제5조는 무효가 아니라고 판단됩니다.",
            "「가시험 고시」 제5조는 상위법령에 위반되지 아니라고 판단됩니다.",
            "「가시험 고시」 제5조는 무효가 아니라고 판단된다.",
        ] {
            let o = emit("r6_judge_affirm.xml", affirm, iyu_art5);
            assert!(
                o.faults.is_empty(),
                "긍정 판단 종결어미 억제 필수({affirm}): {:?}",
                o.faults
            );
        }
        // 이유 섹션의 판단 종결어미(`거부할 수 없다고 판단됩니다`)도 대외적구속력부인 ruling 으로 인식한다.
        let o = emit(
            "r6_judge_iyu_nobind.xml",
            "별도 검토가 필요합니다.",
            "「다시험 업무처리지침」 제8조는 내부 지침에 불과하여 신청을 거부할 수 없다고 판단됩니다.",
        );
        assert_eq!(
            o.faults.len(),
            1,
            "이유 판단 종결어미 대외적구속력부인: {:?}",
            o.faults
        );
        assert_eq!(o.faults[0]["law"], "2100000400001");
        assert_eq!(o.faults[0]["art"], 8000);
        assert_eq!(o.faults[0]["ruling"], "대외적구속력부인");

        // 대조 음성(이중 부정): 긍정형을 부정하는 결론은 억제하지 않는다.
        for dbl in [
            "「가시험 고시」 제5조는 무효가 아니라고 볼 수 없습니다.",
            "「가시험 고시」 제5조는 상위법령에 위반되지 아니라고 볼 수 없습니다.",
            "「가시험 고시」 제5조는 무효가 아니라고 판단하기 어렵습니다.",
        ] {
            let o = emit("r6_judge_double_neg.xml", dbl, iyu_art5);
            assert_eq!(
                o.faults.len(),
                1,
                "이중 부정 과억제 금지({dbl}): {:?}",
                o.faults
            );
            assert_eq!(o.faults[0]["art"], 5000);
        }
        // 기존 긍정 인식 유지(invalidNB-2): `적법하다고/효력이 있다고/유효하다고 판단됩니다`는
        // 종전대로 이유 폴백을 억제한다.
        for affirm in [
            "「가시험 고시」 제5조는 적법하다고 판단됩니다.",
            "「가시험 고시」 제5조는 효력이 있다고 판단됩니다.",
            "「가시험 고시」 제5조는 유효하다고 판단됩니다.",
        ] {
            let o = emit("r6_judge_affirm_existing.xml", affirm, iyu_art5);
            assert!(
                o.faults.is_empty(),
                "기존 긍정 어미 억제 유지({affirm}): {:?}",
                o.faults
            );
        }
    }

    /// r7 대조용 검사기: validNB-3 의 `제4조 제2항` 반례를 검증할 수 있게 `가시험 고시`
    /// 제4조에 항(제1항·제2항)을 둔 픽스처(`sample_checker` 의 가시험 고시 부분 변형).
    fn sample_checker_r7() -> Checker {
        let gosi = mk_law(serde_json::json!({
            "id": "2100000200001",
            "name": "가시험 고시",
            "kind": "고시",
            "doc": "admrul",
            "effective": "",
            "prom_date": "20230115",
            "articles": [
                {
                    "code": 4000,
                    "text": "제4조(절차) ① 추가 보증서를 내야 한다. ② 별도 절차를 따른다.",
                    "paras": [
                        {"no": 1, "text": "① 추가 보증서를 내야 한다."},
                        {"no": 2, "text": "② 별도 절차를 따른다."}
                    ]
                },
                {
                    "code": 5000,
                    "text": "제5조(제한) ① 미납 전력이 있으면 신청을 거부한다. ② 별도 서류를 요구한다.",
                    "paras": [
                        {"no": 1, "text": "① 미납 전력이 있으면 신청을 거부한다."},
                        {"no": 2, "text": "② 별도 서류를 요구한다."}
                    ]
                }
            ]
        }));
        let hunryeong = mk_law(serde_json::json!({
            "id": "2100000300001",
            "name": "나시험 훈령",
            "kind": "훈령",
            "doc": "admrul",
            "effective": "",
            "prom_date": "20260510",
            "articles": [
                {"code": 7000, "text": "제7조(제재) 등록을 취소할 수 있다."}
            ]
        }));
        let jichim = mk_law(serde_json::json!({
            "id": "2100000400001",
            "name": "다시험 업무처리지침",
            "kind": "예규",
            "doc": "admrul",
            "effective": "",
            "prom_date": "20220101",
            "articles": [
                {"code": 8000, "text": "제8조(거부사유) 내부 심사기준 미달 시 반려한다."}
            ]
        }));
        Checker::new(vec![gosi, hunryeong, jichim], "20261218".into())
    }

    #[test]
    fn m2s4_expc_validnb_r7_explicit_subject_subunit_carry_and_judgment_endings_inv05_inv10() {
        let ck = sample_checker_r7();
        let wrap = |hoedap: &str, iyu: &str| {
            format!(
                "<ExpcService><안건번호>25-0915</안건번호><해석일자>20250601</해석일자>\
                 <해석기관명>법제처</해석기관명><회답>{hoedap}</회답><이유>{iyu}</이유></ExpcService>"
            )
        };
        let emit = |name: &str, hoedap: &str, iyu: &str| -> ExpcFileOut {
            expc_bytes_tracked(&ck, name, wrap(hoedap, iyu).as_bytes())
                .unwrap()
                .0
        };
        let pre = "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. ";
        let adv = "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나, ";
        let semi = "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나; ";

        // (1) validNB-1: 문장 경계 역접 이어받기에서 명시 타대상(조례·별개 고시·다른 기관의 지침)은
        //     직전 부정 결론 문장의 대상을 이어받지 않는다. 명시 주어 어휘가 표지 목록 밖이면
        //     제5조를 거짓 방출한다 (`INV-05`).
        for (practice, tail) in [
            (
                "ordinance_subject",
                "그러나 서울특별시 조례는 법령의 위임 없이 효력이 없습니다.",
            ),
            (
                "byeolgae_gosi_subject",
                "그러나 별개 고시는 법령의 위임 없이 효력이 없습니다.",
            ),
            (
                "other_org_jichim_subject",
                "그러나 다른 기관의 지침은 법령의 위임 없이 효력이 없습니다.",
            ),
            (
                "ctrl_other_gosi_subject",
                "그러나 다른 고시는 법령의 위임 없이 효력이 없습니다.",
            ),
        ] {
            let o = emit("r7_nb1_neg.xml", &format!("{pre}{tail}"), "");
            assert!(
                o.faults.is_empty(),
                "{practice} 명시 타대상 이어받기 금지: {:?}",
                o.faults
            );
        }
        // 대조 양성: 표지 없는 생략 문장은 종전대로 직전 부정 문장 대상(제5조)에 귀속한다.
        let o = emit(
            "r7_nb1_pos.xml",
            &format!("{pre}그러나 법령의 위임 없이 신청권을 제한하여 효력이 없습니다."),
            "",
        );
        assert_eq!(
            o.faults.len(),
            1,
            "역접 생략 문장 이어받기 유지: {:?}",
            o.faults
        );
        assert_eq!(o.faults[0]["law"], "2100000200001");
        assert_eq!(o.faults[0]["art"], 5000);
        assert_eq!(o.faults[0]["ruling"], "위임범위일탈");

        // (2) validNB-2: 역접 꼬리 절의 명시 주어(`별개 고시는`·`검토 대상 제4조에서 정한`)는
        //     역접 앞 공통 주어(제5조)로 폴백하지 않는다 (`INV-05`).
        for (practice, tail) in [
            (
                "tail_byeolgae_gosi_subject",
                "별개 고시는 법령의 위임 없이 효력이 없습니다.",
            ),
            (
                "tail_geomto_art4_relative_subject",
                "검토 대상 제4조에서 정한 기준을 법령의 위임 없이 적용하여 효력이 없습니다.",
            ),
            (
                "ctrl_tail_other_gosi_subject",
                "다른 고시는 법령의 위임 없이 효력이 없습니다.",
            ),
            (
                "ctrl_tail_art4e_gyujeong",
                "제4조에 규정된 기준은 법령의 위임 없이 적용하여 효력이 없습니다.",
            ),
        ] {
            let o = emit("r7_nb2_neg.xml", &format!("{adv}{tail}"), "");
            assert!(
                o.faults.is_empty(),
                "{practice} 역접 꼬리 공통 주어 폴백 금지: {:?}",
                o.faults
            );
        }
        // 대조 양성: 꼬리 절에 대상이 없으면 종전대로 역접 앞 공통 주어(제5조)에 귀속한다.
        let o = emit(
            "r7_nb2_pos.xml",
            &format!("{adv}법령의 위임 없이 신청권을 제한하여 효력이 없습니다."),
            "",
        );
        assert_eq!(
            o.faults.len(),
            1,
            "역접 꼬리 공통 주어 귀속 유지: {:?}",
            o.faults
        );
        assert_eq!(o.faults[0]["art"], 5000);
        assert_eq!(o.faults[0]["ruling"], "위임범위일탈");

        // (3) validNB-3: 맨 조문+항 이어받기 — 문장 경계 뒤 `그러나 제4조 제2항은`,
        //     `그러나 제2항은`, `; 제4조 제2항은` 모두 해당 항(para 2)으로 귀속한다.
        for (practice, text, art, para) in [
            (
                "geureona_art4_para2",
                format!("{pre}그러나 제4조 제2항은 법령의 위임 없이 효력이 없습니다."),
                4000,
                2,
            ),
            (
                "carry_para2_after_first_para",
                "「가시험 고시」 제5조 제1항은 상위법령에 위반되지 아니합니다. 그러나 제2항은 법령의 위임 없이 효력이 없습니다.".to_string(),
                5000,
                2,
            ),
            (
                "carry_same_jo_para2_after_first_para",
                "「가시험 고시」 제5조 제1항은 상위법령에 위반되지 아니합니다. 그러나 같은 조 제2항은 법령의 위임 없이 효력이 없습니다.".to_string(),
                5000,
                2,
            ),
            (
                "semi_art4_para2",
                format!("{semi}제4조 제2항은 법령의 위임 없이 효력이 없습니다."),
                4000,
                2,
            ),
        ] {
            let o = emit("r7_nb3_pos.xml", &text, "");
            assert_eq!(
                o.faults.len(),
                1,
                "{practice} 맨 조문+항 이어받기 1건이어야 함: {:?}",
                o.faults
            );
            assert_eq!(o.faults[0]["law"], "2100000200001", "{practice}");
            assert_eq!(o.faults[0]["art"], art, "{practice}");
            assert_eq!(o.faults[0]["para"], para, "{practice}");
            assert_eq!(o.faults[0]["ruling"], "위임범위일탈", "{practice}");
        }
        // 대조 양성: 기존 맨 조문(`그러나 제4조는`)은 종전대로 제4조 통째(para 0)에 귀속한다.
        let o = emit(
            "r7_nb3_ctrl_art4.xml",
            &format!("{pre}그러나 제4조는 법령의 위임 없이 효력이 없습니다."),
            "",
        );
        assert_eq!(o.faults.len(), 1, "맨 조문 이어받기 유지: {:?}", o.faults);
        assert_eq!(o.faults[0]["art"], 4000);
        assert_eq!(o.faults[0]["para"], 0);
        // 대조 음성: 기본 픽스처의 제4조에는 제2항이 없어 `detc_sub_gone` 이 미존재 항을 거른다
        //     (귀속 실패가 아니라 존재하지 않는 항 필터). 같은 문장 안 직접 참조도 0건이다.
        let ck_plain = sample_checker();
        let plain_wrap = |hoedap: &str| {
            format!(
                "<ExpcService><안건번호>25-0915</안건번호><해석일자>20250601</해석일자>\
                 <해석기관명>법제처</해석기관명><회답>{hoedap}</회답><이유></이유></ExpcService>"
            )
        };
        let o = expc_bytes_tracked(
            &ck_plain,
            "r7_nb3_gone.xml",
            plain_wrap("「가시험 고시」 제4조 제2항은 법령의 위임 없이 효력이 없습니다.")
                .as_bytes(),
        )
        .unwrap()
        .0;
        assert!(
            o.faults.is_empty(),
            "미존재 항(제4조 제2항) 필터 유지: {:?}",
            o.faults
        );

        // (4) validNB-4: 판단 종결어미 대칭 — `…는 것으로 판단됩니다`·`위반이라고 판단됩니다`·
        //     `…다고 사료됩니다` 충돌 결론을 인식한다 (`INV-05`).
        for (practice, hoedap, law, art, ruling) in [
            (
                "noneun_geomto_pandan",
                "「가시험 고시」 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없는 것으로 판단됩니다.",
                "2100000200001",
                5000,
                "위임범위일탈",
            ),
            (
                "wiban_irago_pandan",
                "「나시험 훈령」 제7조는 상위법령에 위반이라고 판단됩니다.",
                "2100000300001",
                7000,
                "상위법령위반",
            ),
            (
                "eopda_saryo",
                "「가시험 고시」 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없다고 사료됩니다.",
                "2100000200001",
                5000,
                "위임범위일탈",
            ),
            (
                "noneun_geomto_injeong",
                "「가시험 고시」 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없는 것으로 인정됩니다.",
                "2100000200001",
                5000,
                "위임범위일탈",
            ),
        ] {
            let o = emit("r7_nb4_conflict.xml", hoedap, "");
            assert_eq!(
                o.faults.len(),
                1,
                "{practice} 판단 종결어미 충돌 인식: {:?}",
                o.faults
            );
            assert_eq!(o.faults[0]["law"], law, "{practice}");
            assert_eq!(o.faults[0]["art"], art, "{practice}");
            assert_eq!(o.faults[0]["ruling"], ruling, "{practice}");
        }
        // 대조 긍정: 긍정 판단 종결어미는 종전대로 이유 폴백을 억제한다(0건).
        let iyu_art5 = "「가시험 고시」 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없다.";
        for affirm in [
            "「가시험 고시」 제5조는 효력이 있는 것으로 판단됩니다.",
            "「가시험 고시」 제5조는 효력이 있는 것으로 사료됩니다.",
            "「가시험 고시」 제5조는 위반이 아니라고 판단됩니다.",
            "「가시험 고시」 제5조는 무효가 아니라고 사료됩니다.",
        ] {
            let o = emit("r7_nb4_affirm.xml", affirm, iyu_art5);
            assert!(
                o.faults.is_empty(),
                "긍정 판단 종결어미 억제 유지({affirm}): {:?}",
                o.faults
            );
        }
        // 대조 음성(이중 부정): 긍정 판단 종결어미를 부정하는 결론은 억제하지 않는다.
        let o = emit(
            "r7_nb4_guard.xml",
            "「가시험 고시」 제5조는 적법한 것으로 사료된다고 볼 수 없습니다.",
            iyu_art5,
        );
        assert_eq!(
            o.faults.len(),
            1,
            "긍정 판단 종결어미 이중 부정 과억제 금지: {:?}",
            o.faults
        );
        assert_eq!(o.faults[0]["art"], 5000);
        // 이유 섹션의 판단 종결어미(`거부할 수 없다고 사료됩니다`)도 대외적구속력부인 ruling 으로 인식한다.
        let o = emit(
            "r7_nb4_iyu_saryo.xml",
            "별도 검토가 필요합니다.",
            "「다시험 업무처리지침」 제8조는 내부 지침에 불과하여 신청을 거부할 수 없다고 사료됩니다.",
        );
        assert_eq!(
            o.faults.len(),
            1,
            "이유 판단 종결어미 대외적구속력부인(사료): {:?}",
            o.faults
        );
        assert_eq!(o.faults[0]["law"], "2100000400001");
        assert_eq!(o.faults[0]["art"], 8000);
        assert_eq!(o.faults[0]["ruling"], "대외적구속력부인");
    }

    /// r8 대조: 독립 검증 validNB 3건(규범 종류 주어 어절 경계·비교 상위법령 뒤 단위 이어받기·
    /// 관형형 판단 종결어미 대칭)의 양·음성 대조 (`INV-05`, `INV-10`).
    #[test]
    fn m2s4_expc_validnb_r8_subject_boundary_compare_basis_carry_judgment_symmetry_inv05_inv10() {
        let ck = sample_checker_r7();
        let ck_plain = sample_checker();
        let wrap = |hoedap: &str, iyu: &str| {
            format!(
                "<ExpcService><안건번호>25-0916</안건번호><해석일자>20250601</해석일자>\
                 <해석기관명>법제처</해석기관명><회답>{hoedap}</회답><이유>{iyu}</이유></ExpcService>"
            )
        };
        let emit_ck = |ck: &Checker, name: &str, hoedap: &str, iyu: &str| -> ExpcFileOut {
            expc_bytes_tracked(ck, name, wrap(hoedap, iyu).as_bytes())
                .unwrap()
                .0
        };
        let pre = "「가시험 고시」 제5조는 상위법령에 위반되지 아니합니다. ";
        let adv = "「가시험 고시」 제5조는 상위법령에 위반되지 아니하나, ";

        // (1) validNB-1: 규범 종류 주어 어절 경계 — 복합명사(`산정방법이`·`시정명령이`)와
        //     위임 근거 종속절 주어(`상위법령이`·`법률이`·`모법이`)는 명시 주어가 아니므로
        //     역접 꼬리 공통 주어 폴백과 문장 경계 이어받기가 막히지 않는다.
        for (practice, text) in [
            (
                "a1_compound_sanjeongbangbeobi",
                format!(
                    "{pre}그러나 그 산정방법이 법령의 위임 없이 신청권을 제한하여 효력이 없습니다."
                ),
            ),
            (
                "a2_compound_sanjeongbangbeobeun",
                format!("{adv}그 산정방법은 법령의 위임 없이 신청권을 제한하여 효력이 없습니다."),
            ),
            (
                "a3_sangwibeopryeongi_deleg",
                format!("{pre}그러나 상위법령이 위임한 범위를 벗어나 효력이 없습니다."),
            ),
            (
                "a4_beopryuri_deleg",
                format!("{adv}법률이 위임한 범위를 벗어나 효력이 없습니다."),
            ),
            (
                "a5_mobeobi_deleg",
                format!("{pre}그러나 모법이 예정한 위임 범위를 일탈하여 효력이 없습니다."),
            ),
            (
                "a6_sijeongmyeongryeongi",
                format!(
                    "{adv}시정명령이 아닌 등록취소까지 규정하여 법령의 위임 없이 효력이 없습니다."
                ),
            ),
        ] {
            let o = emit_ck(&ck, "r8_nb1_pos.xml", &text, "");
            assert_eq!(
                o.faults.len(),
                1,
                "{practice} 종속절·복합명사 주어 이어받기 1건이어야 함: {:?}",
                o.faults
            );
            assert_eq!(o.faults[0]["law"], "2100000200001", "{practice}");
            assert_eq!(o.faults[0]["art"], 5000, "{practice}");
            assert_eq!(o.faults[0]["ruling"], "위임범위일탈", "{practice}");
        }
        // 대조: 위임 근거 종속절 주어의 관계절 동사 전 목록(표 기반) — 각 동사마다 어절 경계 뒤
        // `법률이 <동사> …`가 명시 주어로 오인되지 않아 폴백 1건이 유지돼야 한다 (`INV-10`).
        for rel in [
            "위임한",
            "위임하고",
            "위임된",
            "위임받은",
            "수권한",
            "수권하고",
            "수권된",
            "수권받은",
            "정한",
            "정하고",
            "정해진",
            "정해놓은",
            "규정한",
            "규정하고",
            "규정된",
            "예정한",
            "허용한",
            "마련한",
            "마련된",
        ] {
            let text = format!("{adv}법률이 {rel} 사항을 법령의 위임 없이 정하여 효력이 없습니다.");
            let o = emit_ck(&ck, "r8_nb1_rel_verb.xml", &text, "");
            assert_eq!(
                o.faults.len(),
                1,
                "관계절 동사 `{rel}` 뒤 종속절 주어 폴백 1건이어야 함: {:?}",
                o.faults
            );
            assert_eq!(o.faults[0]["law"], "2100000200001", "{rel}");
            assert_eq!(o.faults[0]["art"], 5000, "{rel}");
            assert_eq!(o.faults[0]["ruling"], "위임범위일탈", "{rel}");
        }
        // 대조 음성: 어절 경계 뒤의 규범 종류 주어(`조례는`·`법률은`·`시행령은`)는 종전대로
        // 명시 주어로 인정되어 이어받지 않는다(과잉 이어받기 금지).
        for (practice, text) in [
            (
                "ctrl_ordinance_subject",
                format!("{pre}그러나 서울특별시 조례는 법령의 위임 없이 효력이 없습니다."),
            ),
            (
                "ctrl_statute_subject",
                format!("{pre}그러나 법률은 법령의 위임 없이 효력이 없습니다."),
            ),
            (
                "ctrl_decree_subject",
                format!("{pre}그러나 시행령은 법령의 위임 없이 효력이 없습니다."),
            ),
        ] {
            let o = emit_ck(&ck, "r8_nb1_neg.xml", &text, "");
            assert!(
                o.faults.is_empty(),
                "{practice} 규범 종류 명시 주어 이어받기 금지: {:?}",
                o.faults
            );
        }

        // (2) validNB-2: 선행 부정 문장에 비교 상위법령 조문(`「가시험법」 제10조에 위반되지
        //     아니…`)이 있어도 맨 항·`같은 조 제2항` 이어받기가 유지된다(미등록·등록 법률 양쪽).
        for (ckname, cur_ck) in [("unknown_statute", &ck), ("registered_statute", &ck_plain)] {
            for (practice, text) in [
                (
                    "b1_bare_para2",
                    "「가시험 고시」 제5조 제1항은 「가시험법」 제10조에 위반되지 아니합니다. 그러나 제2항은 법령의 위임 없이 효력이 없습니다.",
                ),
                (
                    "b2_same_jo_para2",
                    "「가시험 고시」 제5조 제1항은 「가시험법」 제10조에 위반되지 아니합니다. 그러나 같은 조 제2항은 법령의 위임 없이 효력이 없습니다.",
                ),
                (
                    "b4_split_para2",
                    "「가시험 고시」 제5조 제1항은 「가시험법」 제10조에 위반되지 아니하나, 제2항은 법령의 위임 없이 효력이 없습니다.",
                ),
            ] {
                let o = emit_ck(cur_ck, "r8_nb2_pos.xml", text, "");
                assert_eq!(
                    o.faults.len(),
                    1,
                    "{ckname}/{practice} 비교 상위법령 뒤 단위 이어받기 1건이어야 함: {:?}",
                    o.faults
                );
                assert_eq!(o.faults[0]["law"], "2100000200001", "{ckname}/{practice}");
                assert_eq!(o.faults[0]["art"], 5000, "{ckname}/{practice}");
                assert_eq!(o.faults[0]["para"], 2, "{ckname}/{practice}");
                assert_eq!(o.faults[0]["ruling"], "위임범위일탈", "{ckname}/{practice}");
            }
        }
        // 대조 양성: 비교 문구가 아닌 타법률 조문 참조는 종전대로 문맥을 끊는다.
        let o = emit_ck(
            &ck_plain,
            "r8_nb2_neg.xml",
            "「가시험 고시」 제5조 제1항은 확인되었습니다. 「가시험법」 제10조는 별도 기준을 정합니다. 그러나 제2항은 법령의 위임 없이 효력이 없습니다.",
            "",
        );
        assert!(
            o.faults.is_empty(),
            "비교 문구 없는 타법률 조문 참조 뒤 문맥 단절 유지: {:?}",
            o.faults
        );

        // (3) validNB-3: 관형형 판단 종결어미 대칭 — 긍정 억제(`아닌/아니한 것으로 판단·사료`)와
        //     이중부정 가드(`…것으로 …된다고 볼 수 없`)를 양쪽 함께 넓힌다.
        let iyu_art5 = "「가시험 고시」 제5조는 법령의 위임 없이 신청권을 제한하여 효력이 없다.";
        for (practice, hoedap) in [
            (
                "c1_muhyo_anin_pandan",
                "「가시험 고시」 제5조는 무효가 아닌 것으로 판단됩니다.",
            ),
            (
                "c2_wiban_anin_saryo",
                "「가시험 고시」 제5조는 상위법령 위반이 아닌 것으로 사료됩니다.",
            ),
            (
                "ctrl_wibeop_anheun_saryo",
                "「가시험 고시」 제5조는 위법하지 않은 것으로 사료됩니다.",
            ),
            (
                "ctrl_wiban_anihan_pandan",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니한 것으로 판단됩니다.",
            ),
        ] {
            let o = emit_ck(&ck, "r8_nb3_affirm.xml", hoedap, iyu_art5);
            assert!(
                o.faults.is_empty(),
                "{practice} 관형형 긍정 판단 억제: {:?}",
                o.faults
            );
        }
        for (practice, hoedap) in [
            (
                "c3_wibeop_anheun_saryo_mot",
                "「가시험 고시」 제5조는 위법하지 않은 것으로 사료된다고 볼 수 없습니다.",
            ),
            (
                "c4_wiban_anihan_pandan_mot",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니한 것으로 판단된다고 볼 수 없습니다.",
            ),
            (
                "ctrl_muhyo_anin_pandan_mot",
                "「가시험 고시」 제5조는 무효가 아닌 것으로 판단된다고 볼 수 없습니다.",
            ),
            (
                "ctrl_wiban_anihan_saryo_mot",
                "「가시험 고시」 제5조는 상위법령에 위반되지 아니한 것으로 사료된다고 볼 수 없습니다.",
            ),
        ] {
            let o = emit_ck(&ck, "r8_nb3_guard.xml", hoedap, iyu_art5);
            assert_eq!(
                o.faults.len(),
                1,
                "{practice} 관형형 이중부정 가드 1건이어야 함: {:?}",
                o.faults
            );
            assert_eq!(o.faults[0]["law"], "2100000200001", "{practice}");
            assert_eq!(o.faults[0]["art"], 5000, "{practice}");
            assert_eq!(o.faults[0]["ruling"], "위임범위일탈", "{practice}");
        }
    }
}
