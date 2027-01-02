//! klaw-check: `ksem/klawc.py` 의 3단계 구조 검사를 Rust 로 옮긴 것.
//!
//! 옮긴 함수: `art_matches`, `ref_resolves`, `index`, `check`(안의 `_after`, `_art_after`, `plabel` 포함),
//! `ymd`, `last_amend_date`, `tarjan`(= `analysis.sccs`), `detc_check`.
//! 같은 입력에서 파이썬과 같은 결함 목록(키·키 순서·값·형·차례)과, `check` 가 인용 dict 에 남기는 변경
//! (`status`, 대안 법령으로 바꾼 `dst`·`dst_name`·`status_note`)을 낸다. 결정적 코드만 쓴다.

pub mod expc;
pub mod nonprint;
pub mod py;
pub mod signals;

pub use expc::{expc_bytes_tracked, expc_file, ExpcBynameHit, ExpcFileOut, ExpcWitness};

use indexmap::{IndexMap, IndexSet};
use py::*;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub use serde_json;
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

pub type R<T> = Result<T, String>;
pub(crate) type Obj = Map<String, Value>;

/// 입력 XML 파일 크기 상한 (#24 §5). XML 을 통째로 읽는 `detc_file`·`prec_file`·
/// `expc_file` 세 리더가 함께 쓴다. 값은 캐시 봉투 상한(`MAX_DETC_ENVELOPE_BYTES`
/// 등, #68 validNB-2)과 같은 64 MiB 로 맞췄다: 증인 봉투보다 큰 입력은 어차피
/// 캐시에 들어갈 수 없으므로 통째로 읽지 않고 skip 으로 가시화한다.
///
/// `pub` 인 이유(#264 validNB-1): `--cache-dir` 경로는 위 세 `*_file` 을 거치지
/// 않고 `main.rs` 에서 `fs::read` 로 읽은 뒤 `*_bytes_tracked` 로 바로 넘긴다.
/// 그 경로가 같은 상수로 통째 읽기를 막아야 상한이 우회되지 않으므로, 값은
/// 여기 한 곳만 진리원으로 둔다(복사 상수 금지).
pub const MAX_XML_INPUT_BYTES: u64 = 64 * 1024 * 1024;

const GANADA: &[&str] = &[
    "가", "나", "다", "라", "마", "바", "사", "아", "자", "차", "카", "타", "파", "하", "거", "너",
    "더", "러", "머", "버", "서", "어", "저", "처", "커", "터", "퍼", "허",
];

// ------------------------------------------------------------ 정규식 (klawc.py 와 같은 이름)

pub(crate) fn rx(pat: &str) -> Regex {
    regex::RegexBuilder::new(&pyre(pat))
        .size_limit(1 << 26)
        .build()
        .unwrap_or_else(|e| panic!("{pat}: {e}"))
}

macro_rules! re_static {
    ($name:ident, $pat:expr) => {
        fn $name() -> &'static Regex {
            static R: OnceLock<Regex> = OnceLock::new();
            R.get_or_init(|| rx($pat))
        }
    };
    (pub(crate) $name:ident, $pat:expr) => {
        pub(crate) fn $name() -> &'static Regex {
            static R: OnceLock<Regex> = OnceLock::new();
            R.get_or_init(|| rx($pat))
        }
    };
}

// #583: 병렬(`와`·`과`·`또는`·`이나`·`나`)·범위(`내지`·`에서 … 까지`·`∼`·`–`)·상대 하위 단위(`제1항 및 제2항`, `제1호 및 제2호`)와 `적용한다` 지원.
re_static!(
    add_amend,
    r"((?:제\s*\d+\s*조(?:\s*의\s*\d+)?(?:\s*제\s*\d+\s*항)?(?:\s*제\s*\d+\s*호(?:\s*의\s*\d+)?)?(?:\s*[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목)?(?:\s*(?:본문|단서|전단|후단|각\s*(?:호|목)(?:\s*외의\s*부분)?))?)(?:\s*(?:까지\s*)?(?:및|또는|와|과|이나|나|,|·|ㆍ|부터|에서|내지|~|∼|～|–|—|-)\s*(?:같은\s*(?:조|항|호)\s*)?(?:제\s*\d+\s*조(?:\s*의\s*\d+)?(?:\s*제\s*\d+\s*항)?(?:\s*제\s*\d+\s*호(?:\s*의\s*\d+)?)?(?:\s*[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목)?|제\s*\d+\s*항(?:\s*제\s*\d+\s*호(?:\s*의\s*\d+)?)?(?:\s*[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목)?|제\s*\d+\s*호(?:\s*의\s*\d+)?(?:\s*[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목)?|[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목)(?:\s*(?:본문|단서|전단|후단|각\s*(?:호|목)(?:\s*외의\s*부분)?))?)*(?:\s*까지)?)\s*의\s*개정\s*규정"
);
re_static!(
    add_eff,
    r"(\d{4}년\s*\d{1,2}월\s*\d{1,2}일|공포\s*후\s*\d+\s*(?:개월|년|일)[^,.]{0,15}날)부터\s*(?:시행|적용|\z)"
);
re_static!(
    add_unit_rx,
    r"(?:제\s*(\d+)\s*조(?:\s*의\s*(\d+))?(?:\s*제\s*(\d+)\s*항)?(?:\s*제\s*(\d+)\s*호(?:\s*의\s*(\d+))?)?(?:\s*([가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허])목)?|제\s*(\d+)\s*항(?:\s*제\s*(\d+)\s*호(?:\s*의\s*(\d+))?)?(?:\s*([가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허])목)?|제\s*(\d+)\s*호(?:\s*의\s*(\d+))?(?:\s*([가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허])목)?|([가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허])목)"
);
re_static!(add_art_head_rx, r"제\d+조(?:의\d+)?\s*\(([^)]*)\)");
// 부칙 조 경계 (#600): 문장·줄 첫머리의 제목 없는 조문과 새 부칙 머리.
// 문장 중간의 조문 인용(`다만, 제99조의 개정규정은 ...`)은 첫머리가 아니라 경계가 아니고,
// 타법 개정 지시문의 대상 조문(`제5조 중 "..."을 ...`)은 `add_art_boundaries` 가 걸러 낸다.
re_static!(
    add_art_bare_rx,
    r"(?m)^[^\S\n]*(제\d+조(?:의\d+)?)(?:[^\S\n]+|$)"
);
re_static!(add_addendum_head_rx, r"(?m)^[^\S\n]*부칙(?:[^\S\n]|<|$)");
// 타법개정 부칙 머리 뒤 괄호의 개정 법령명 (#24): `부칙 <법률 제21065호, 2025. 10. 1.> (정부조직법)`
re_static!(
    addendum_owner_rx,
    r"^부\s*칙\s*<[^>\n]{1,80}>\s*\(([^()\n]{1,80})\)"
);
re_static!(add_quoted_law_rx, r"「([^」]{1,80})」");
re_static!(
    amend_mark,
    r"[<〈＜\[〔【]\s*(?:개\s*정|신\s*설|전\s*문\s*개\s*정|본\s*조\s*신\s*설|제\s*목\s*개\s*정)([^>〉＞\]〕】]*)[>〉＞\]〕】]"
);
re_static!(ymd_rx, r"(\d{4})\.\s*(\d{1,2})\.\s*(\d{1,2})");
// 개선입법 시한 표기는 점 표기만이 아니라 년월일·ISO 표기로도 쓰인다 (#24).
// 년월일 시한을 못 읽으면 시한이 지나도 헌법불합치 결함이 침묵으로 사라진다.
re_static!(
    detc_deadline,
    r"(?:(\d{4})\.\s*(\d{1,2})\.\s*(\d{1,2})\.?|(\d{4})\s*년\s*(\d{1,2})\s*월\s*(\d{1,2})\s*일|(\d{4})-(\d{1,2})-(\d{1,2}))\s*(?:을|를)?\s*(?:시한으로|까지)"
);
re_static!(pub(crate) detc_art_rx, r"제(\d+)조(?:의(\d+))?");
re_static!(detc_phrase_rx, r#"[‘“"']([^’”"'\n]{2,200})[’”"']"#);
re_static!(pub(crate) detc_old_rx, r"^\s*\([^()]*전의\s*것");
re_static!(
    pub(crate) detc_rel_head_rx,
    r"^\s*(?:같은\s*(?:조|항|호)\s*)?(?:제\s*(\d+)\s*항(?:\s*(?:전문|후문|본문|단서|전단|후단))?)?\s*(?:제\s*(\d+)\s*호(?:\s*의\s*(\d+))?)?"
);
re_static!(
    detc_rel_step_rx,
    r"^\s*(?:까지\s*)?(?P<sep>부터|에서|내지|~|∼|～|–|—|-|및|또는|와|과|이나|나|,|·|ㆍ)\s*(?:같은\s*(?:조|항|호)\s*)?(?:제\s*(?P<p>\d+)\s*항(?:\s*(?:전문|후문|본문|단서|전단|후단))?(?:\s*제\s*(?P<pi>\d+)\s*호(?:\s*의\s*(?P<pib>\d+))?)?|제\s*(?P<i>\d+)\s*호(?:\s*의\s*(?P<ib>\d+))?|(?P<monly>[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허])목)"
);
re_static!(pub(crate) detc_partial_rx, r"중|가운데|부분|전단|후단|전문|후문|본문|단서");
re_static!(pub(crate) detc_addenda_rx, r"부칙\s*\z");
re_static!(detc_interim_stop, r"적용을\s*중지");
re_static!(detc_interim_cont, r"계속\s*적용");
re_static!(
    detc_dismiss_rx,
    r"(?:각하|기각)(?:한다|하며|하고|하되|하나|하지만)"
);
re_static!(case_no_rx, r"\d{2,4}헌[가-힣]{1,2}\d+");
re_static!(item_prefix_rx, r"^\s*\d+(?:의\d+)?\.\s*");
// 주문 항 표지: 숫자(`1.`)만이 아니라 목(`가.`)·괄호 숫자(`(1)`) 항도 별도 주문 항이다 (#160 NB-1).
re_static!(
    detc_disposition_item_rx,
    r"^\s*(?:\d+(?:의\d+)?\.|[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]\.|\(\d+(?:의\d+)?\))\s*"
);
re_static!(
    mok_prefix_rx,
    r"^\s*[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]\.\s*"
);
re_static!(
    deleted_rx,
    r"^\s*(?:제\d+조(?:의\d+)?\s*)?삭제\s*(?:<[^>]*>|\[[^\]]*\]|\([^)]*\)|\s)*\z"
);

pub(crate) fn frx(pat: &str) -> fancy_regex::Regex {
    fancy_regex::RegexBuilder::new(&pyre(pat))
        .backtrack_limit(10_000_000)
        .build()
        .unwrap_or_else(|e| panic!("fancy_regex {pat}: {e}"))
}

fn detc_rulings() -> &'static [(&'static str, fancy_regex::Regex)] {
    static R: OnceLock<Vec<(&'static str, fancy_regex::Regex)>> = OnceLock::new();
    R.get_or_init(|| {
        vec![
            (
                "한정위헌",
                frx(r"해석하는\s*한\s*헌법에\s*위반(?:된다|되고|되며|되나|되므로|되지만)(?!고)"),
            ),
            (
                "한정합헌",
                frx(r"해석하는\s*한\s*헌법에\s*위반되지\s*아니(?:한다|하고|하며|하나|하므로|하지만|하더라도)"),
            ),
            (
                "위헌선언불가",
                frx(r"헌법에\s*위반된다고\s*선언할\s*수\s*없(?:다|으나|으므로|지만)?"),
            ),
            (
                "합헌",
                frx(r"헌법에\s*위반되지\s*아니(?:한다|하고|하며|하나|하므로|하지만|하더라도)"),
            ),
            (
                "위헌",
                frx(r"헌법에\s*위반(?:된다|되고|되며|되나|되므로|되지만)(?!고)"),
            ),
            (
                "헌법불합치",
                frx(r"헌법에\s*합치(?:되지|하지)\s*아니(?:한다|하나|하고|하므로|하며|하지만|하더라도)"),
            ),
        ]
    })
}

fn detc_jumun_rx() -> &'static fancy_regex::Regex {
    static R: OnceLock<fancy_regex::Regex> = OnceLock::new();
    R.get_or_init(|| {
        let dh = r"[^\S\n]*";
        let pat = format!(
            r"(?s)(?:[\[【]{dh}주{dh}문{dh}[\]】]|(?:^|\n){dh}주{dh}문(?=[^\S\n]|\n))(.*?)(?=[\[【]{dh}이{dh}유{dh}[\]】]|\n{dh}이{dh}유(?:{dh}\n|[^\S\n]{{2,}}|[^\S\n]+\d)|\z)"
        );
        frx(&pat)
    })
}

fn detc_sent_rx() -> &'static fancy_regex::Regex {
    static R: OnceLock<fancy_regex::Regex> = OnceLock::new();
    R.get_or_init(|| {
        frx(r"(?<=다)\.(?=\s|\z)|(?<=[고며])\s*,(?=\s)|(?<=아니하고|아니하며|위반되고|위반되며)(?=\s)|;|\n(?=\s*\d+\.\s)")
    })
}

pub(crate) fn detc_gu_rx() -> &'static fancy_regex::Regex {
    static R: OnceLock<fancy_regex::Regex> = OnceLock::new();
    R.get_or_init(|| frx(r"(?<![가-힣])구\s*\z"))
}

pub(crate) fn detc_qual_rx() -> &'static fancy_regex::Regex {
    static R: OnceLock<fancy_regex::Regex> = OnceLock::new();
    R.get_or_init(|| frx(r"(?<![가-힣])(?:중|가운데)(?![가-힣])"))
}

pub(crate) fn detc_unit_rx() -> &'static fancy_regex::Regex {
    static R: OnceLock<fancy_regex::Regex> = OnceLock::new();
    R.get_or_init(|| {
        frx(r",|[·ㆍ]|(?<![가-힣])및(?![가-힣])|(?<=[조항호목0-9]|부분)(?:과|와)(?=\s)")
    })
}

fn detc_mask_rxs() -> &'static [Regex] {
    static R: OnceLock<Vec<Regex>> = OnceLock::new();
    R.get_or_init(|| {
        vec![
            rx(r"‘[^’]*’"),
            rx(r"“[^”]*”"),
            rx(r#""[^"\n]*""#),
            rx(r"'[^'\n]*'"),
        ]
    })
}

/// `re.split(r"(?<=다)\.\s*|시행하고,|시행하며,", s)` (뒤보기를 손으로)
fn add_sent_split(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut piece_start = 0;
    let mut prev: Option<char> = None;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let mut end = None;
        if c == '.' && prev == Some('다') {
            let mut e = i + 1;
            while let Some(&(j, d)) = it.peek() {
                if is_space(d) {
                    e = j + d.len_utf8();
                    it.next();
                } else {
                    break;
                }
            }
            end = Some(e);
        } else if (c == '시'
            && (s[i..].starts_with("시행하고,") || s[i..].starts_with("시행하며,")))
            || (c == '적' && (s[i..].starts_with("적용하고,") || s[i..].starts_with("적용하며,")))
        {
            let e = i + "시행하고,".len();
            while let Some(&(j, _)) = it.peek() {
                if j < e {
                    it.next();
                } else {
                    break;
                }
            }
            end = Some(e);
        }
        if let Some(e) = end {
            out.push(&s[piece_start..i]);
            piece_start = e;
            // 맞은 조각의 마지막 글자가 다음 뒤보기의 '앞 글자'다
            prev = s[..e].chars().next_back();
        } else {
            prev = Some(c);
        }
    }
    out.push(&s[piece_start..]);
    out
}

/// 부칙 머리 괄호의 개정 법령명 (#24).
///
/// 타법개정으로 붙은 부칙은 `부칙 <법률 제21065호, 2025. 10. 1.> (정부조직법)`처럼
/// 머리 뒤 괄호에 그 부칙의 주인 법령명이 붙고, 그 부칙의 개정규정 인용은 붙어 있는
/// 법령이 아니라 그 개정 법령(이 법)의 본문 조문이다. 자법 부칙 머리에는 괄호
/// 법령명이 없다.
fn addendum_owner(text: &str) -> Option<String> {
    let c = addendum_owner_rx().captures(text.trim_start())?;
    let name = c.get(1)?.as_str().trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// 개정규정 인용 바로 앞이 타법 개정법률 명시인가.
///
/// 자법 부칙 시행일 열거가 `법률 제20001호 ○○법 일부개정법률 제22조 및
/// 제23조의2의 개정규정`처럼 다른 법령의 개정법률을 명시하면 그 조문은
/// 자법 본문이 아니라 그 개정법률 주인 법령의 조문이다. 머리 주인 귀속
/// (#24)과 `「타법」` 인용 제외(#559) 어느 쪽에도 걸리지 않는 형태라
/// 자법 조문으로 오인돼 왔다.
///
/// 마지막 절(`.`·`,`·줄바꿈 뒤) 안에서만 `법률 제N호`·`대통령령 제N호`를
/// 찾아 앞선 호의 자법명이 뒤따르는 번호 없는 타법 열거 항목으로 번지지 않게
/// 한다. `이 법`·`본법` 등 자법 지시어는 제외하지 않으며, 후보가 자법 정규화
/// 이름을 부분문자열로 포함할 때도 과소 제외(잔여 오탐 감수, `종전의 자법` 등
/// 수식 구절의 INV-05 결함 은폐 방지) 방향으로 보수 판정한다.
fn explicit_other_amendment_act(prefix: &str, self_norm: &str) -> bool {
    let mut tail = prefix.trim_end();
    // `... 일부개정법률 법 제23조의2`처럼 주인 법령을 `법`으로 되받는 형태.
    if let Some(t) = tail.strip_suffix(" 법") {
        tail = t.trim_end();
    }
    let Some(before) = [
        "일부개정법률",
        "전부개정법률",
        "일부개정령",
        "전부개정령",
        "일부개정규칙",
        "전부개정규칙",
        "일부개정조례",
        "전부개정조례",
    ]
    .iter()
    .find_map(|sfx| tail.strip_suffix(sfx)) else {
        return false;
    };
    // 앞선 호(`1.`·`2.`)의 공포번호가 뒤 항목으로 번지지 않게 마지막 절 안에서만 후보를 뽑는다.
    let clause = before
        .rsplit(['.', ',', ';', '\n'])
        .next()
        .unwrap_or(before)
        .trim();
    let cand = match clause.rfind("호 ") {
        Some(p) if clause[..p].contains("법률 제") || clause[..p].contains("대통령령 제") => {
            &clause[p + "호 ".len()..]
        }
        _ => clause,
    }
    .trim();
    if cand.is_empty() || cand.chars().count() > 80 {
        return false;
    }
    // 후보가 법령명 꼴(`…에 관한 법률` 포함)로 끝나지 않으면 개정법률 주인 명시로 보지 않는다.
    if !["법", "법률", "령", "규칙", "조례"]
        .iter()
        .any(|sfx| cand.ends_with(sfx))
    {
        return false;
    }
    let strip_marks = |s: &str| -> String {
        norm(s)
            .chars()
            .filter(|c| !matches!(c, 'ㆍ' | '·' | '・' | '「' | '」'))
            .collect()
    };
    let cand_norm = strip_marks(cand);
    // `이 법 일부개정법률`·`본 법률`·`이 법령`·`이 대통령령` 등 자법 지시어는
    // 타법 명시가 아니다(#559 대칭; `같은 법`은 앞선 타법 지칭이라 유지).
    // `norm` 은 공백만 지우므로 "본 법률" 과 "본법률" 은 같은 key 로 모인다.
    if matches!(
        cand_norm.as_str(),
        "이법"
            | "이법률"
            | "이법령"
            | "이영"
            | "이규칙"
            | "이조례"
            | "이대통령령"
            | "본법"
            | "본법률"
            | "본령"
            | "본규칙"
            | "본조례"
    ) {
        return false;
    }
    let self_stripped = strip_marks(self_norm);
    !self_stripped.is_empty() && !cand_norm.contains(&self_stripped)
}

/// 부칙 한 절 안의 조 경계: (문자 위치, 타법개정 조인가)
///
/// - 제목 있는 조문(`제1조(다른 법률의 개정)`)은 절 안 어디에 있어도 경계다.
/// - 제목 없는 조문(`제2조 이 법은 ...`)과 새 부칙 머리(`부칙 <법률 ...>`)는 줄·절 첫머리에서만 경계다.
///   문장 중간의 조문 인용(`다만, 제99조의 개정규정은 ...`)과 타법 개정 지시문의 대상 조문
///   (`제5조 중 "..."을 ...`)을 조 경계로 오인하면 타법개정 상태가 엉뚱하게 끝난다 (#600).
fn add_art_boundaries(sent: &str) -> Vec<(usize, bool)> {
    let mut b: Vec<(usize, bool)> = Vec::new();
    for c in add_art_head_rx().captures_iter(sent) {
        let ttl = c.get(1).map_or("", |g| g.as_str());
        let is_other = ttl.contains("다른") && (ttl.contains("개정") || ttl.contains("폐지"));
        b.push((c.get(0).unwrap().start(), is_other));
    }
    for m in add_art_bare_rx().captures_iter(sent) {
        // 조 번호 뒤 같은 줄 나머지가 타법 개정 지시문이면(`제5조 중 "..."을 ...`) 조 표제가 아니다
        let tail = &sent[m.get(0).unwrap().end()..];
        let rest = tail[..tail.find('\n').unwrap_or(tail.len())].trim_start();
        if is_amend_directive(rest) {
            continue;
        }
        b.push((m.get(0).unwrap().start(), false));
    }
    for m in add_addendum_head_rx().find_iter(sent) {
        b.push((m.start(), false));
    }
    // 같은 자리에 겹치면 먼저 넣은 제목 있는 경계를 남긴다
    b.sort_by_key(|&(p, _)| p);
    b.dedup_by_key(|(p, _)| *p);
    b
}

/// 타법 개정 지시문의 대상 조문 꼴인가: `제5조 중 "..."을 "..."로 한다`, `제5조부터 ...`
fn is_amend_directive(rest: &str) -> bool {
    const WORDS: &[&str] = &[
        "중", "부터", "까지", "및", "또는", "각", "본문", "전단", "후단", "단서",
    ];
    if WORDS.iter().any(|w| rest.starts_with(w)) {
        return true;
    }
    let mut ch = rest.chars();
    matches!(ch.next(), Some('제')) && ch.next().is_some_and(|c| c.is_ascii_digit())
}

// ------------------------------------------------------------ 입력 (법령 JSON 가운데 검사에 쓰는 것만)

fn null() -> Value {
    Value::Null
}
fn empty_str() -> Value {
    Value::String(String::new())
}
fn false_v() -> Value {
    Value::Bool(false)
}

#[derive(Deserialize)]
struct SubIn {
    no: Value,
    #[serde(default = "empty_str")]
    text: Value,
    #[serde(default = "false_v")]
    deleted: Value,
}
#[derive(Deserialize)]
struct ItemIn {
    no: Value,
    #[serde(default = "empty_str")]
    text: Value,
    #[serde(default)]
    subs: Vec<SubIn>,
    #[serde(default = "false_v")]
    deleted: Value,
}
#[derive(Deserialize)]
struct ParaIn {
    no: Value,
    #[serde(default = "null")]
    deleted: Value,
    #[serde(default = "empty_str")]
    text: Value,
    #[serde(default)]
    items: Vec<ItemIn>,
}
#[derive(Deserialize)]
struct ArtIn {
    code: Value,
    #[serde(default = "false_v")]
    deleted: Value,
    /// 별표·관계 문서·영문법령 조의 자리 표지 (#841). 본문 자리는 제목·영문이라 문언 신호 대상이 아니다.
    #[serde(default = "false_v")]
    no_sem: Value,
    #[serde(default = "null")]
    effective: Value,
    #[serde(default = "empty_str")]
    text: Value,
    #[serde(default)]
    paras: Vec<ParaIn>,
    #[serde(default = "empty_str")]
    note_date: Value,
    #[serde(default = "null")]
    note_detc: Value,
}
#[derive(Deserialize)]
struct AnnexIn {
    kind: Value,
    code: Value,
}
#[derive(Deserialize)]
pub struct LawIn {
    id: String,
    name: String,
    #[serde(default = "null")]
    context: Value,
    #[serde(default = "null")]
    effective: Value,
    /// 조문 목록. 빠지면(오타 `artikles` 등) 조문 없는 법령으로 조용히 성공하지 않도록 필수로 받는다 (#766).
    articles: Vec<ArtIn>,
    #[serde(default)]
    annexes: Vec<AnnexIn>,
    #[serde(default = "false_v")]
    annex_unsure: Value,
    #[serde(default = "null")]
    annex_known: Value,
    #[serde(default = "null")]
    addendum: Value,
    #[serde(default = "empty_str")]
    addendum_date: Value,
    #[serde(default = "empty_str")]
    base_date: Value,
    /// parse_law_xml 이 모든 부칙에서 뽑은 문언 신호 (d, 종류, 내용, 원문 조각) (#142)
    #[serde(default = "null")]
    add_signals: Value,
    #[serde(default = "null")]
    eff_clause: Value,
    #[serde(default = "null")]
    expiry: Value,
    #[serde(default = "null")]
    doc: Value,
    #[serde(default = "empty_str")]
    doc_date: Value,
    #[serde(default = "empty_str")]
    reg_date: Value,
    #[serde(default = "false_v")]
    old_version: Value,
    #[serde(default = "null")]
    kind: Value,
    #[serde(default = "null")]
    mst: Value,
    /// `klaw-xml` 공포일·발령일. 행정규칙의 두 판본을 가르는 실제 판본 칸 (#2 BLK-1).
    #[serde(default = "null")]
    prom_date: Value,
}

/// klaw-xml parse 출력 한 줄 `{"file", "law", "err"}`
#[derive(Deserialize)]
pub struct Wrapped {
    pub law: Option<LawIn>,
    #[serde(default)]
    pub err: Option<Value>,
}

impl Wrapped {
    /// wrapped 줄에 비어 있지 않은 `err` 가 실려 있으면 오류 메시지를 돌려준다 (#634).
    ///
    /// 빈 비문자열(`err: 0`, `false`, `[]`, `{}`)은 파이썬 참거짓으로 거짓이라 오류가 아니다 (#766).
    pub fn err_message(&self) -> Option<String> {
        match self.err.as_ref() {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.trim().is_empty() => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(v) if !truthy(v) => None,
            Some(v) => Some(format!("err 칸의 값이 문자열이 아니다: {v}")),
        }
    }
}

/// JSON 한 줄의 같은 객체 안에 같은 키가 두 번 나오는지 본다 (#766).
/// `serde_json` 은 중복 키에서 마지막 값을 조용히 쓰므로, 경계에서 먼저 드러낸다.
/// 키를 찾으면 `Some(키)`, 없으면 None. JSON 모양이 깨졌으면 Err(그 판단은 serde 가 한다).
pub fn dup_key(line: &str) -> R<Option<String>> {
    let b = line.as_bytes();
    let mut i = 0usize;
    let mut dup = None;
    scan_json_value(b, &mut i, &mut dup)?;
    Ok(dup)
}

fn json_skip_ws(b: &[u8], i: &mut usize) {
    while *i < b.len() && matches!(b[*i], b' ' | b'\t' | b'\n' | b'\r') {
        *i += 1;
    }
}

/// 키 문자열의 내용 구간(따옴표 사이)만 돌려준다. 이스케이프는 그대로 둔 채 건너뛴다
/// (같은 이스케이프 표기끼리는 바이트 비교로 충분하고, 다르면 `key_decoded` 로 견준다).
fn json_key_span<'a>(b: &'a [u8], i: &mut usize) -> R<&'a [u8]> {
    if b.get(*i) != Some(&b'"') {
        return Err("JSON 키가 문자열이 아니다".into());
    }
    *i += 1;
    let st = *i;
    while *i < b.len() {
        match b[*i] {
            b'"' => {
                let raw = &b[st..*i];
                *i += 1;
                return Ok(raw);
            }
            b'\\' => *i += 2,
            _ => *i += 1,
        }
    }
    Err("JSON 문자열이 닫히지 않았다".into())
}

fn json_key_decoded(raw: &[u8]) -> String {
    let mut out: Vec<u8> = Vec::with_capacity(raw.len());
    let mut i = 0usize;
    while i < raw.len() {
        if raw[i] != b'\\' {
            out.push(raw[i]);
            i += 1;
            continue;
        }
        i += 1;
        let Some(&e) = raw.get(i) else { break };
        match e {
            b'"' => out.push(b'"'),
            b'\\' => out.push(b'\\'),
            b'/' => out.push(b'/'),
            b'b' => out.push(8),
            b'f' => out.push(12),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'u' => {
                let hex = std::str::from_utf8(raw.get(i + 1..i + 5).unwrap_or(b"")).unwrap_or("");
                let v = u32::from_str_radix(hex, 16).unwrap_or(0xFFFD);
                // 서로게이트 쌍(\ud83d\ude00)은 실제 문자(😀)와 같은 키다.
                let mut paired = None;
                if (0xD800..0xDC00).contains(&v)
                    && raw.get(i + 5) == Some(&b'\\')
                    && raw.get(i + 6) == Some(&b'u')
                {
                    let hex2 =
                        std::str::from_utf8(raw.get(i + 7..i + 11).unwrap_or(b"")).unwrap_or("");
                    if let Ok(lo) = u32::from_str_radix(hex2, 16) {
                        if (0xDC00..0xE000).contains(&lo) {
                            paired = char::from_u32(0x10000 + ((v - 0xD800) << 10) + (lo - 0xDC00));
                        }
                    }
                }
                let c = paired.or_else(|| char::from_u32(v)).unwrap_or('\u{fffd}');
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                i += 4;
                if paired.is_some() {
                    i += 6;
                }
            }
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn json_key_eq(a: &[u8], b: &[u8]) -> bool {
    if a == b {
        return true;
    }
    if !a.contains(&b'\\') && !b.contains(&b'\\') {
        return false;
    }
    json_key_decoded(a) == json_key_decoded(b)
}

/// 객체 하나의 키들. 흔한 경우(적은 수의 키)에는 해시·문자열 할당 없이 선형 비교한다.
fn key_seen<'a>(keys: &mut Vec<&'a [u8]>, raw: &'a [u8]) -> bool {
    for k in keys.iter() {
        if json_key_eq(k, raw) {
            return true;
        }
    }
    keys.push(raw);
    false
}

/// 반복문으로 훑는다: 재귀 깊이 상한에서 검사를 포기하지 않는다(깊은 중첩에서도 중복 키를 본다).
fn scan_json_value<'a>(b: &'a [u8], i: &mut usize, dup: &mut Option<String>) -> R<()> {
    #[derive(PartialEq)]
    enum Want {
        /// 객체: 키 또는 `}` (첫 항목) / 키만 (쉼표 뒤)
        Key {
            first: bool,
        },
        Colon,
        /// 값 하나 (객체 값·배열 원소·최상위)
        Value {
            first_in_array: bool,
        },
        /// 값 뒤: 쉼표 또는 닫는 괄호
        CommaOrEnd,
    }
    struct Frame<'a> {
        obj: bool,
        keys: Vec<&'a [u8]>,
    }
    let mut stack: Vec<Frame> = Vec::new();
    let mut want = Want::Value {
        first_in_array: false,
    };
    loop {
        json_skip_ws(b, i);
        let Some(&c) = b.get(*i) else {
            return Err("JSON 값이 잘렸다".into());
        };
        match want {
            Want::Key { first } => {
                if first && c == b'}' {
                    *i += 1;
                    stack.pop();
                    if stack.is_empty() {
                        return Ok(());
                    }
                    want = Want::CommaOrEnd;
                    continue;
                }
                let raw = json_key_span(b, i)?;
                let frame = stack.last_mut().expect("객체 프레임");
                if key_seen(&mut frame.keys, raw) && dup.is_none() {
                    *dup = Some(json_key_decoded(raw));
                }
                want = Want::Colon;
            }
            Want::Colon => {
                if c != b':' {
                    return Err("JSON 객체에 ':' 가 없다".into());
                }
                *i += 1;
                want = Want::Value {
                    first_in_array: false,
                };
            }
            Want::Value { first_in_array } => {
                if first_in_array && c == b']' {
                    *i += 1;
                    stack.pop();
                    if stack.is_empty() {
                        return Ok(());
                    }
                    want = Want::CommaOrEnd;
                    continue;
                }
                match c {
                    b'{' => {
                        *i += 1;
                        stack.push(Frame {
                            obj: true,
                            keys: Vec::new(),
                        });
                        want = Want::Key { first: true };
                    }
                    b'[' => {
                        *i += 1;
                        stack.push(Frame {
                            obj: false,
                            keys: Vec::new(),
                        });
                        want = Want::Value {
                            first_in_array: true,
                        };
                    }
                    b'"' => {
                        json_key_span(b, i)?;
                        if stack.is_empty() {
                            return Ok(());
                        }
                        want = Want::CommaOrEnd;
                    }
                    _ => {
                        let st = *i;
                        while *i < b.len()
                            && !matches!(b[*i], b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r')
                        {
                            *i += 1;
                        }
                        if *i == st {
                            return Err("JSON 값이 비었다".into());
                        }
                        if stack.is_empty() {
                            return Ok(());
                        }
                        want = Want::CommaOrEnd;
                    }
                }
            }
            Want::CommaOrEnd => {
                let frame = stack.last().expect("부모 프레임");
                let close = if frame.obj { b'}' } else { b']' };
                match c {
                    b',' => {
                        *i += 1;
                        want = if frame.obj {
                            Want::Key { first: false }
                        } else {
                            Want::Value {
                                first_in_array: false,
                            }
                        };
                    }
                    c if c == close => {
                        *i += 1;
                        stack.pop();
                        if stack.is_empty() {
                            return Ok(());
                        }
                        want = Want::CommaOrEnd;
                    }
                    _ => {
                        return Err(if frame.obj {
                            "JSON 객체가 닫히지 않았다".into()
                        } else {
                            "JSON 배열이 닫히지 않았다".into()
                        });
                    }
                }
            }
        }
    }
}

// ------------------------------------------------------------ 압축한 법령

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sub {
    no: Code,
    deleted: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    no: Code,
    subs: Vec<Sub>,
    deleted: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Para {
    no: Code,
    deleted: bool,
    items: Vec<Item>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Art {
    pub(crate) deleted: bool,
    /// `_after(a.get("effective"))` (기준일이 없으면 "")
    aeff: String,
    paras: Vec<Para>,
    /// `last_amend_date(a)` (헌재결정례·유권해석 대조를 켰을 때만)
    pub(crate) amend: String,
    /// `_art_text(a)` (헌재결정례·유권해석 대조를 켰을 때만)
    pub(crate) body: String,
    /// `note_detc` 에 실린 사건번호 집합 (헌재결정례 대조를 켰을 때만)
    note_detc_cases: Vec<String>,
}

/// 부칙 범위 전개 상한 (#24). 실제 법령의 조문 수와 한 조의 항·호 수를
/// 넉넉히 넘되 손상 입력의 무제한 전개는 막는다. 상한은 끝점을 포함한
/// 전개 개수 기준이며 (#127 N3), 상한을 넘는 범위는 중간 단위를 침묵
/// 절단하지 않고 명시 오류로 거부한다.
const MAX_ADDENDUM_ART_RANGE: i64 = 10_000;
const MAX_ADDENDUM_SUB_RANGE: i64 = 1_000;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Addendum {
    /// `l.get('addendum_date', '')` 의 str()
    date_str: String,
    /// 부칙 머리 괄호의 개정 법령명 (#24). 타법개정 부칙이면 그 법령이
    /// 개정규정 인용의 주인이고, 자법 부칙이면 `None`.
    owner: Option<String>,
    /// 개정규정이 가리키는 조와 그 문장 앞 120자(번호)
    refs: Vec<(Code, u32)>,
    quotes: Vec<String>,
    dates: IndexMap<(Code, String, String, String), BTreeSet<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedAddendum {
    date_str: String,
    /// 구 캐시에는 없는 칸이라 기본값 `None`(자법 부칙)으로 읽는다 (#24).
    #[serde(default)]
    owner: Option<String>,
    refs: Vec<(Code, u32)>,
    quotes: Vec<String>,
    dates: Vec<((Code, String, String, String), Vec<String>)>,
}

/// JSON 직렬화 안전 `Law` 스냅샷 (비문자열 맵 키 충돌 없이 `IndexMap` 삽입 순서를 보존, `#388` Part 3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedLaw {
    id: String,
    name: String,
    context: bool,
    leff: String,
    have: Vec<(Code, Code)>,
    arts: Vec<(Code, Vec<Art>)>,
    add: Option<CachedAddendum>,
    pub signals: Vec<Obj>,
    pub periods: Vec<Obj>,
    pub expiries: Vec<Obj>,
    base_date: String,
    doc: Option<String>,
    #[serde(default)]
    doc_date: String,
    #[serde(default)]
    annex_unsure: bool,
    #[serde(default)]
    annex_known: bool,
    #[serde(default)]
    reg_date: String,
    #[serde(default)]
    old_version: bool,
    #[serde(default)]
    eff_digits: String,
    /// 정체성 칸(`record_id`용 원본). 구 캐시는 기본값 빈 문자열로 읽힌다 (#2).
    #[serde(default)]
    kind: String,
    #[serde(default)]
    mst: String,
    #[serde(default)]
    effective_raw: String,
    #[serde(default)]
    doc_date_raw: String,
    #[serde(default)]
    prom_date: String,
}

pub struct Law {
    pub(crate) id: String,
    pub(crate) name: String,
    context: bool,
    /// `_after(l.get("effective"))`
    leff: String,
    have: HashSet<(Code, Code)>,
    annex_unsure: bool,
    annex_known: bool,
    /// `index(laws)[id]`: 조 번호 → 같은 번호의 사본들 (처음 나온 차례)
    arts: IndexMap<Code, Vec<Art>>,
    add: Option<Addendum>,
    /// `signal_faults` 가 이 법령에서 내는 결함 (#142)
    pub signals: Vec<Obj>,
    /// `period_faults` 가 이 법령에서 내는 결함 (#221)
    pub periods: Vec<Obj>,
    /// `expiry_faults` 가 이 법령에서 내는 결함 (#214)
    pub expiries: Vec<Obj>,
    pub(crate) base_date: String,
    pub(crate) doc: Option<String>,
    doc_date: String,
    reg_date: String,
    pub(crate) old_version: bool,
    eff_digits: String,
    /// 정체성 칸: `kind`·`mst`와 접기 전 판본 원본(`effective`·`doc_date`·`prom_date`).
    /// `doc_date`·`eff_digits`는 숫자만 남긴 파생값이라 정체성 해시에는 원본을 쓴다 (#2).
    pub(crate) kind: String,
    mst: String,
    effective_raw: String,
    doc_date_raw: String,
    pub(crate) prom_date: String,
}

/// 크레이트 중립 법령 정체성 스키마 식별자 (`#2`, klaw-num과 동일 규약).
pub const LAW_IDENTITY_SCHEMA_V1: &str = "klaw.law_identity.v1";
const LAW_RECORD_TYPE: &str = "Law";

/// `klaw.law_identity.v1` 정규 페이로드. 키를 ASCII 사전순으로 고정한 정적 구조체라
/// `preserve_order` 활성 여부와 무관하게 klaw-num·타 크레이트와 바이트 단위로 같다.
/// 판본 칸(`doc_date`·`effective`·`mst`·`prom_date`)은 누락·null·`""`를 `""`로, 정수는 십진
/// 문자열로 접고, 문자열 칸은 전부 NFC 정규화한다(#83 규약).
#[derive(Serialize)]
struct CanonicalLawIdentityPayload {
    context: bool,
    doc: String,
    doc_date: String,
    effective: String,
    id: String,
    kind: String,
    mst: String,
    name: String,
    old_version: bool,
    prom_date: String,
    schema: &'static str,
    #[serde(rename = "type")]
    record_type: &'static str,
}

fn nfc(s: &str) -> String {
    s.nfc().collect()
}

/// 판본 칸 접기(klaw-num `edition_of`와 동일): null·누락은 빈 문자열, 문자열은 그대로,
/// 정수는 십진 문자열. 그 밖의 형은 손상 입력이라 오류로 낸다(#83·#754).
fn edition_text(v: &Value, what: &str) -> R<String> {
    match v {
        Value::Null => Ok(String::new()),
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Ok(i.to_string()),
            None => Err(format!("{what} 이(가) 문자열도 정수도 아니다: {n}")),
        },
        other => Err(format!("{what} 이(가) 문자열이 아니다: {other}")),
    }
}

impl Law {
    /// klaw-spec 정규 타입 `RecordId` 해시 참조 (#2, klaw-num #83과 동일 규약).
    ///
    /// 정체성 칸(id·name·kind·doc·old_version·context)과 판본 칸(effective·doc_date·mst·prom_date)을
    /// NFC 정규화해 정규 JSON 해시한다. 같은 법령이 타 크레이트에서 같은 참조를 갖고,
    /// 다중 판본·연혁본·보조 문서·문맥 사본은 갈린다(INV-04·INV-06).
    /// `prom_date` 는 행정규칙처럼 `mst`·`doc_date`·`effective` 가 비어도 같은 행정규칙ID 의
    /// 두 판본을 가르는 `klaw-xml` 공포일·발령일이다 (#2 BLK-1).
    pub fn record_id(&self) -> klaw_spec::RecordId {
        let payload = CanonicalLawIdentityPayload {
            context: self.context,
            doc: nfc(self.doc.as_deref().unwrap_or("")),
            doc_date: nfc(&self.doc_date_raw),
            effective: nfc(&self.effective_raw),
            id: nfc(&self.id),
            kind: nfc(&self.kind),
            mst: nfc(&self.mst),
            name: nfc(&self.name),
            old_version: self.old_version,
            prom_date: nfc(&self.prom_date),
            schema: LAW_IDENTITY_SCHEMA_V1,
            record_type: LAW_RECORD_TYPE,
        };
        klaw_spec::RecordId::from_canonical_json(&payload)
            .expect("Law identity canonical JSON serialization must not fail")
    }

    pub fn to_cached(&self) -> CachedLaw {
        let mut have: Vec<(Code, Code)> = self.have.iter().cloned().collect();
        have.sort();
        let arts: Vec<(Code, Vec<Art>)> = self
            .arts
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let add = self.add.as_ref().map(|a| CachedAddendum {
            date_str: a.date_str.clone(),
            owner: a.owner.clone(),
            refs: a.refs.clone(),
            quotes: a.quotes.clone(),
            dates: a
                .dates
                .iter()
                .map(|(k, v)| (k.clone(), v.iter().cloned().collect()))
                .collect(),
        });
        CachedLaw {
            id: self.id.clone(),
            name: self.name.clone(),
            context: self.context,
            leff: self.leff.clone(),
            have,
            arts,
            add,
            signals: self.signals.clone(),
            periods: self.periods.clone(),
            expiries: self.expiries.clone(),
            base_date: self.base_date.clone(),
            doc: self.doc.clone(),
            doc_date: self.doc_date.clone(),
            annex_unsure: self.annex_unsure,
            annex_known: self.annex_known,
            reg_date: self.reg_date.clone(),
            old_version: self.old_version,
            eff_digits: self.eff_digits.clone(),
            kind: self.kind.clone(),
            mst: self.mst.clone(),
            effective_raw: self.effective_raw.clone(),
            doc_date_raw: self.doc_date_raw.clone(),
            prom_date: self.prom_date.clone(),
        }
    }

    pub fn from_cached(c: CachedLaw) -> Self {
        let have: HashSet<(Code, Code)> = c.have.into_iter().collect();
        let arts: IndexMap<Code, Vec<Art>> = c.arts.into_iter().collect();
        let add = c.add.map(|a| Addendum {
            date_str: a.date_str,
            owner: a.owner,
            refs: a.refs,
            quotes: a.quotes,
            dates: a
                .dates
                .into_iter()
                .map(|(k, v)| (k, v.into_iter().collect()))
                .collect(),
        });
        Self {
            id: c.id,
            name: c.name,
            context: c.context,
            leff: c.leff,
            have,
            arts,
            add,
            signals: c.signals,
            periods: c.periods,
            expiries: c.expiries,
            base_date: c.base_date,
            doc: c.doc,
            doc_date: c.doc_date,
            annex_unsure: c.annex_unsure,
            annex_known: c.annex_known,
            reg_date: c.reg_date,
            old_version: c.old_version,
            eff_digits: c.eff_digits,
            kind: c.kind,
            mst: c.mst,
            effective_raw: c.effective_raw,
            doc_date_raw: c.doc_date_raw,
            prom_date: c.prom_date,
        }
    }

    /// `annex_fault`·`check_ref`(`ref_resolves`·`art_after`·`date_adjust`·`doc_unverifiable` 포함)가 참조하는
    /// 모든 구조·시효·문서 메타 필드의 결정적 SHA-256 지문 (`#39`: `dst_law_structural_sha` / `src_law_sha`).
    pub fn structural_sha256(&self) -> String {
        use sha2::{Digest, Sha256};
        #[derive(Serialize)]
        struct ArtStructuralView<'a> {
            deleted: bool,
            aeff: &'a str,
            paras: &'a [Para],
        }
        #[derive(Serialize)]
        struct LawStructuralView<'a> {
            id: &'a str,
            name: &'a str,
            context: bool,
            leff: &'a str,
            have: Vec<(Code, Code)>,
            arts: Vec<(&'a Code, Vec<ArtStructuralView<'a>>)>,
            base_date: &'a str,
            doc: &'a Option<String>,
            doc_date: &'a str,
            annex_unsure: bool,
            annex_known: bool,
            reg_date: &'a str,
            old_version: bool,
            eff_digits: &'a str,
        }
        let mut have: Vec<(Code, Code)> = self.have.iter().cloned().collect();
        have.sort();
        let arts: Vec<(&Code, Vec<ArtStructuralView<'_>>)> = self
            .arts
            .iter()
            .map(|(code, arr)| {
                let views = arr
                    .iter()
                    .map(|a| ArtStructuralView {
                        deleted: a.deleted,
                        aeff: &a.aeff,
                        paras: &a.paras,
                    })
                    .collect();
                (code, views)
            })
            .collect();
        let view = LawStructuralView {
            id: &self.id,
            name: &self.name,
            context: self.context,
            leff: &self.leff,
            have,
            arts,
            base_date: &self.base_date,
            doc: &self.doc,
            doc_date: &self.doc_date,
            annex_unsure: self.annex_unsure,
            annex_known: self.annex_known,
            reg_date: &self.reg_date,
            old_version: self.old_version,
            eff_digits: &self.eff_digits,
        };
        let bytes = serde_json::to_vec(&view).expect("LawStructuralView JSON 직렬화");
        let mut h = Sha256::new();
        h.update(b"klaw-check-law-structural-v1\0");
        h.update(&bytes);
        let d = h.finalize();
        let mut out = String::with_capacity(64);
        for b in d {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{b:02x}");
        }
        out
    }
}

/// 참거짓 칸. 참거짓만 받고, 문자열 `"false"`·숫자 0/1 은 명시 오류로 거부한다 (#766).
/// 파이썬 참거짓으로 읽으면 `context: "false"` 가 참이 되어 문맥 법령 검사가 통째로 사라진다.
fn flag(v: &Value, what: &str) -> R<bool> {
    match v {
        Value::Null => Ok(false),
        Value::Bool(b) => Ok(*b),
        other => Err(format!("{what} 는 참거짓(true/false)이어야 한다: {other}")),
    }
}

/// `_after(v)`: 기준일보다 뒤인 시행일(9999년 자리 표시자 제외)이면 그 값, 아니면 "".
fn after(v: &Value, date: &str) -> R<String> {
    if date.is_empty() {
        return Ok(String::new());
    }
    // 정수 시행일은 십진 문자열로 접는다(판본 칸 규약 #83). 그 밖의 형은 오류.
    let s = edition_text(v, "시행일")?;
    let d = digits_only(&s);
    Ok(
        if clen(&d) == 8 && !d.starts_with("9999") && d.as_str() > date {
            d
        } else {
            String::new()
        },
    )
}

fn text_of(v: &Value) -> R<&str> {
    match v {
        Value::String(s) => Ok(s),
        v if !truthy(v) => Ok(""),
        v => Err(format!("본문이 문자열이 아니다: {v}")),
    }
}

/// `last_amend_date(art)`
fn last_amend_date(a: &ArtIn) -> R<String> {
    let mut parts: Vec<&str> = vec![text_of(&a.text)?];
    for p in &a.paras {
        if flag(&p.deleted, "항의 deleted")? {
            continue;
        }
        parts.push(text_of(&p.text)?);
        for it in &p.items {
            if flag(&it.deleted, "호의 deleted")? {
                continue;
            }
            parts.push(text_of(&it.text)?);
            for sb in &it.subs {
                if flag(&sb.deleted, "목의 deleted")? {
                    continue;
                }
                parts.push(text_of(&sb.text)?);
            }
        }
    }
    let mut best = String::new();
    for t in parts {
        for m in amend_mark().captures_iter(t) {
            // 개정일도 `ymd()` 와 같은 달력 검증·양끝 글루 가드를 거친다 (#24).
            // `<개정 2026. 13. 40.>`·`<개정 12026. 1. 1.>` 같은 값은 개정일이 아니다.
            for (_, (y, mo, d)) in dotted_ymd_cands(m.get(1).unwrap().as_str()) {
                if !p_valid((y, mo, d)) {
                    continue;
                }
                let s = format!("{y:04}{mo:02}{d:02}");
                if s > best {
                    best = s;
                }
            }
        }
    }
    // 조문참고자료 개정일(`note_date`)도 같은 달력 검증·글루 가드·전각 정규화를 거친다 (#24).
    let nd = ymd(text_of(&a.note_date)?);
    if nd > best {
        best = nd;
    }
    Ok(best)
}

pub(crate) fn phrase_key(t: &str) -> String {
    t.chars()
        .filter(|&c| !is_space(c) && !"「」『』<>〈〉.,ㆍ·".contains(c))
        .collect()
}

fn art_body_key(a: &ArtIn) -> R<String> {
    // 삭제된 항·호·목 본문은 본문 동일성 키에 섞지 않는다 (#839).
    let mut parts: Vec<&str> = vec![text_of(&a.text)?];
    for p in &a.paras {
        if flag(&p.deleted, "항의 deleted")? {
            continue;
        }
        parts.push(text_of(&p.text)?);
        for it in &p.items {
            if flag(&it.deleted, "호의 deleted")? {
                continue;
            }
            parts.push(text_of(&it.text)?);
            for sb in &it.subs {
                if flag(&sb.deleted, "목의 deleted")? {
                    continue;
                }
                parts.push(text_of(&sb.text)?);
            }
        }
    }
    Ok(phrase_key(&parts.join(" ")))
}

fn extract_note_detc_cases(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Value::Array(arr) = v {
        for entry in arr {
            if let Some(Value::Array(cases)) = entry.as_array().and_then(|e| e.get(1)) {
                for c in cases {
                    if let Some(s) = c.as_str() {
                        out.push(s.to_string());
                    }
                }
            }
        }
    }
    out
}

/// 별표·별지 `kind` 도메인 검증. 생산자(klaw-resolve `annex_scan`, klaw-xml 별표 목록)는
/// 1(별표)·2(별지)만 낸다. 그 밖의 값을 별지로 접거나 목록에 그대로 적재하면 깨진 입력이
/// 그럴듯한 결함·거짓 해소로 둔갑하므로, 인용 행과 법령 별표 목록 양쪽에서 명시 오류로
/// 거부한다 (#24, #139 리뷰 NB-2·NB-3).
fn check_annex_kind(kind: &Code) -> R<()> {
    if *kind != Code::S(1) && *kind != Code::S(2) {
        return Err(format!(
            "annex kind 를 알 수 없다: {kind} (1=별표, 2=별지 필요)"
        ));
    }
    Ok(())
}

pub fn compact_law(l: LawIn, date: &str, want_amend: bool) -> R<Law> {
    let context = flag(&l.context, "context")?;
    let annex_unsure = flag(&l.annex_unsure, "annex_unsure")?;
    let annex_known = flag(&l.annex_known, "annex_known")?;
    let old_version = flag(&l.old_version, "old_version")?;
    let mut arts: IndexMap<Code, Vec<Art>> = IndexMap::new();
    for a in &l.articles {
        let mut paras = Vec::with_capacity(a.paras.len());
        for p in &a.paras {
            let mut items = Vec::with_capacity(p.items.len());
            for it in &p.items {
                let mut subs = Vec::with_capacity(it.subs.len());
                for sb in &it.subs {
                    let stxt = text_of(&sb.text)?;
                    let sdel = flag(&sb.deleted, "호의 하위 항목 deleted")?
                        || (!stxt.is_empty()
                            && deleted_rx().is_match(&mok_prefix_rx().replace(stxt, "")));
                    subs.push(Sub {
                        no: Code::from_value(&sb.no)?,
                        deleted: sdel,
                    });
                }
                let itxt = text_of(&it.text)?;
                let idel = flag(&it.deleted, "호의 deleted")?
                    || (!itxt.is_empty()
                        && deleted_rx().is_match(&item_prefix_rx().replace(itxt, "")));
                items.push(Item {
                    no: Code::from_value(&it.no)?,
                    subs,
                    deleted: idel,
                });
            }
            paras.push(Para {
                no: Code::from_value(&p.no)?,
                deleted: flag(&p.deleted, "항의 deleted")?,
                items,
            });
        }
        let art = Art {
            deleted: flag(&a.deleted, "조의 deleted")?,
            aeff: after(&a.effective, date)?,
            paras,
            amend: if want_amend {
                last_amend_date(a)?
            } else {
                String::new()
            },
            body: if want_amend {
                art_body_key(a)?
            } else {
                String::new()
            },
            note_detc_cases: if want_amend {
                extract_note_detc_cases(&a.note_detc)
            } else {
                Vec::new()
            },
        };
        arts.entry(Code::from_value(&a.code)?)
            .or_default()
            .push(art);
    }
    let mut have = HashSet::new();
    for x in &l.annexes {
        // 목록 쪽 kind 도 인용 쪽과 대칭으로 검증한다. 손상된 kind 가 적재되면 정상 인용이
        // 거짓 danglingAnnex 가 되거나 손상 인용과 우연히 맞아 해소로 통과할 수 있다
        // (#139 리뷰 NB-3). 본번 0 code 는 상류가 실제로 낼 수 있어 적재는 유지하고,
        // 해소 차단은 annex_fault 의 main_zero 게이트가 맡는다 (#139).
        let kind = Code::from_value(&x.kind)?;
        check_annex_kind(&kind)?;
        have.insert((kind, Code::from_value(&x.code)?));
    }
    let add_text = text_of(&l.addendum)?;
    let add = if add_text.is_empty() {
        None
    } else {
        let mut ad = Addendum {
            date_str: py_str(&l.addendum_date)?,
            owner: addendum_owner(&add_text),
            refs: Vec::new(),
            quotes: Vec::new(),
            dates: IndexMap::new(),
        };
        let self_norm = norm(&l.name);
        let mut other_law_art = false;
        // 같은 조 개정규정이 문장마다 반복돼도 결함이 중복으로 쌓이지 않게
        // 부칙 전체에서 한 번만 등록한다 (#24). 시행일 표는 반복 언급마다
        // 기록해야 날짜 충돌을 볼 수 있어 그대로 둔다.
        let mut seen_refs: HashSet<Code> = HashSet::new();
        for sent in add_sent_split(add_text) {
            let heads: Vec<(usize, bool)> = add_art_boundaries(sent);
            let effs: Vec<(usize, String)> = add_eff()
                .captures_iter(sent)
                .map(|c| {
                    (
                        c.get(0).unwrap().start(),
                        c.get(1).unwrap().as_str().to_string(),
                    )
                })
                .collect();
            let mut qi: Option<u32> = None;
            for m in add_amend().captures_iter(sent) {
                let m0 = m.get(0).unwrap();
                let m_start = m0.start();
                let m_end = m0.end();
                let active_other = heads
                    .iter()
                    .rev()
                    .find(|&&(p, _)| p <= m_start)
                    .map(|&(_, o)| o)
                    .unwrap_or(other_law_art);
                if active_other {
                    continue;
                }
                // 바로 앞에 타법 `「...」` 이 붙은 개정규정(예: `「타법」 제99조의 개정규정`)은 본 법이 아니다 (#559).
                let prefix = &sent[..m_start];
                if let Some(qc) = add_quoted_law_rx().captures_iter(prefix).last() {
                    let q0 = qc.get(0).unwrap();
                    let qname = norm(qc.get(1).unwrap().as_str());
                    let between = &prefix[q0.end()..];
                    if !qname.is_empty()
                        && qname != self_norm
                        && between.chars().count() <= 60
                        && !between.contains("이 법")
                        && !between.contains("이 영")
                        && !between.contains("이 규칙")
                        && !between.contains("이 조례")
                        && !between.contains("같은 법")
                        && !between.contains("다만")
                    {
                        continue;
                    }
                }
                // 바로 앞이 타법 개정법률 명시(`법률 제N호 ○○법 일부개정법률 제X조…의
                // 개정규정`)이면 그 조문은 자법 본문이 아니다. 주인 이름이 자법과
                // 같으면 자법 개정법률이라 제외하지 않는다.
                if explicit_other_amendment_act(prefix, &self_norm) {
                    continue;
                }
                // 한 문장에 시행일이 둘 이상이면 개정규정 뒤에 오는 가장 가까운 시행일을 연결한다 (#559).
                let dm: Option<&str> = effs
                    .iter()
                    .find(|&&(pos, _)| pos >= m_end)
                    .map(|(_, d)| d.as_str())
                    .or_else(|| {
                        if effs.len() == 1 {
                            Some(effs[0].1.as_str())
                        } else {
                            None
                        }
                    });
                let m1 = m.get(1).unwrap().as_str();
                // 조 본번호와 가지번호를 함께 들고 다닌다. 가지조 끝점 범위에서도
                // 중간 plain 조를 전개해야 하기 때문이다 (#127 B1).
                let mut cur_art: Option<(Code, Option<i64>, Option<i64>)> = None;
                let mut cur_pn = String::new();
                let mut cur_item_s = String::new();
                let mut prev_unit: Option<(
                    usize,
                    Code,
                    Option<i64>,
                    Option<i64>,
                    String,
                    String,
                    String,
                )> = None;
                for am in add_unit_rx().captures_iter(m1) {
                    let am0 = am.get(0).unwrap();
                    let (code, cur_main, cur_sub, pn, item_s, mok_s) = if let Some(g1) = am.get(1) {
                        let main_s = g1.as_str();
                        let sub_s = am.get(2).map_or("", |x| x.as_str());
                        let pn = am.get(3).map_or("", |x| x.as_str()).to_string();
                        let item_s = match (am.get(4), am.get(5)) {
                            (Some(i), Some(ib)) => {
                                format!("{}의{}", i.as_str(), ib.as_str())
                            }
                            (Some(i), None) => i.as_str().to_string(),
                            _ => String::new(),
                        };
                        let mok_s = am.get(6).map_or("", |x| x.as_str()).to_string();
                        let code = artnum(main_s, sub_s)?;
                        let cm = main_s.parse::<i64>().ok();
                        let cs = if sub_s.is_empty() {
                            Some(0)
                        } else {
                            sub_s.parse::<i64>().ok()
                        };
                        cur_art = Some((code.clone(), cm, cs));
                        cur_pn = pn.clone();
                        cur_item_s = item_s.clone();
                        (code, cm, cs, pn, item_s, mok_s)
                    } else if let Some(g7) = am.get(7) {
                        let Some((ref c, cm, cs)) = cur_art else {
                            continue;
                        };
                        let pn = g7.as_str().to_string();
                        let item_s = match (am.get(8), am.get(9)) {
                            (Some(i), Some(ib)) => {
                                format!("{}의{}", i.as_str(), ib.as_str())
                            }
                            (Some(i), None) => i.as_str().to_string(),
                            _ => String::new(),
                        };
                        let mok_s = am.get(10).map_or("", |x| x.as_str()).to_string();
                        cur_pn = pn.clone();
                        cur_item_s = item_s.clone();
                        (c.clone(), cm, cs, pn, item_s, mok_s)
                    } else if let Some(g11) = am.get(11) {
                        let Some((ref c, cm, cs)) = cur_art else {
                            continue;
                        };
                        let item_s = match (Some(g11), am.get(12)) {
                            (Some(i), Some(ib)) => {
                                format!("{}의{}", i.as_str(), ib.as_str())
                            }
                            (Some(i), None) => i.as_str().to_string(),
                            _ => String::new(),
                        };
                        let mok_s = am.get(13).map_or("", |x| x.as_str()).to_string();
                        cur_item_s = item_s.clone();
                        (c.clone(), cm, cs, cur_pn.clone(), item_s, mok_s)
                    } else if let Some(g14) = am.get(14) {
                        let Some((ref c, cm, cs)) = cur_art else {
                            continue;
                        };
                        let mok_s = g14.as_str().to_string();
                        (c.clone(), cm, cs, cur_pn.clone(), cur_item_s.clone(), mok_s)
                    } else {
                        continue;
                    };
                    let q = *qi.get_or_insert_with(|| {
                        ad.quotes.push(prefix_chars(sent, 120).to_string());
                        (ad.quotes.len() - 1) as u32
                    });
                    if let Some((pe, ref p_code, p_main, p_sub, ref p_pn, ref p_item, ref p_mok)) =
                        prev_unit
                    {
                        let sep = strip(&m1[pe..am0.start()]);
                        let is_rng =
                            matches!(sep, "부터" | "내지" | "~" | "∼" | "～" | "–" | "—" | "-")
                                || (sep == "에서" && strip(&m1[am0.end()..]).starts_with("까지"));
                        if is_rng {
                            // 범위 전개 (#127, #131): 열거 가능한 중간 plain 단위와
                            // 같은 본번호 범위의 중간 가지, 그리고 가지조·가지호 끝점의
                            // 끝 본번호 본단위 및 끝점 앞 중간 가지(의2..의(b-1))는 전부
                            // 전개하고, 역방향 범위와 상한 초과(끝점 포함 개수 기준)는
                            // 명시 오류로 거부한다. 범위만으로 열거할 수 없는 잔여(중간
                            // 본번호 단위의 가지 예: `제2조..제5조`의 `제3조의2`, 시작
                            // 단위 뒤의 하위 단위 개수)만 전개 대상이 아니며 이 주석으로
                            // 명시한다. 침묵 절단으로 숨기지 않는다.
                            macro_rules! reg_date {
                                ($c:expr, $pn:expr, $it:expr, $mk:expr) => {
                                    if let Some(d) = dm {
                                        ad.dates
                                            .entry(($c, $pn, $it, $mk))
                                            .or_default()
                                            .insert(d.to_string());
                                    }
                                };
                            }
                            macro_rules! reg_art {
                                ($main:expr, $sub:expr) => {{
                                    let mid = artnum(
                                        &$main.to_string(),
                                        &if $sub == 0 {
                                            String::new()
                                        } else {
                                            $sub.to_string()
                                        },
                                    )?;
                                    reg_date!(
                                        mid.clone(),
                                        String::new(),
                                        String::new(),
                                        String::new()
                                    );
                                    if seen_refs.insert(mid.clone()) {
                                        ad.refs.push((mid, q));
                                    }
                                }};
                            }
                            let parse_item = |s: &str| -> Option<(i64, i64)> {
                                if let Some((a, b)) = s.split_once('의') {
                                    Some((a.parse().ok()?, b.parse().ok()?))
                                } else {
                                    Some((s.parse().ok()?, 0))
                                }
                            };
                            let item_label = |(m, b): (i64, i64)| -> String {
                                if b == 0 {
                                    format!("제{m}호")
                                } else {
                                    format!("제{m}호의{b}")
                                }
                            };
                            let unit_label =
                                |c: &Code, pn: &str, item: &str, mok: &str| -> String {
                                    let mut out = artlabel(c);
                                    if !pn.is_empty() {
                                        out.push_str(&format!("제{pn}항"));
                                    }
                                    if !item.is_empty() {
                                        if let Some(it) = parse_item(item) {
                                            out.push_str(&item_label(it));
                                        }
                                    }
                                    if !mok.is_empty() {
                                        out.push_str(&format!("{mok}목"));
                                    }
                                    out
                                };
                            let (Some(pm), Some(ps), Some(cm), Some(cs)) =
                                (p_main, p_sub, cur_main, cur_sub)
                            else {
                                return Err("부칙 범위 전개 불가: 조 번호가 너무 큼".to_string());
                            };
                            let pn_num = |s: &str| -> Result<i64, String> {
                                if s.is_empty() {
                                    Ok(0)
                                } else {
                                    s.parse::<i64>().map_err(|_| {
                                        "부칙 범위 전개 불가: 항 번호가 너무 큼".to_string()
                                    })
                                }
                            };
                            let item_num = |s: &str| -> Result<(i64, i64), String> {
                                if s.is_empty() {
                                    Ok((0, 0))
                                } else {
                                    parse_item(s).ok_or_else(|| {
                                        "부칙 범위 전개 불가: 호 번호가 너무 큼".to_string()
                                    })
                                }
                            };
                            let mok_num = |s: &str| -> i64 {
                                GANADA
                                    .iter()
                                    .position(|&g| g == s)
                                    .map(|i| i as i64 + 1)
                                    .unwrap_or(0)
                            };
                            let p_pn_n = pn_num(p_pn)?;
                            let c_pn_n = pn_num(&pn)?;
                            let p_item_n = item_num(p_item)?;
                            let c_item_n = item_num(&item_s)?;
                            let p_mok_n = mok_num(p_mok);
                            let c_mok_n = mok_num(&mok_s);
                            // 역방향 범위는 손상·오타 입력으로 보고 fail-closed (#127 N1).
                            let p_key = (pm, ps, p_pn_n, p_item_n.0, p_item_n.1, p_mok_n);
                            let c_key = (cm, cs, c_pn_n, c_item_n.0, c_item_n.1, c_mok_n);
                            if c_key < p_key {
                                return Err(format!(
                                    "부칙 범위 역방향 거부: {}부터 {}까지",
                                    unit_label(p_code, p_pn, p_item, p_mok),
                                    unit_label(&code, &pn, &item_s, &mok_s)
                                ));
                            }
                            // 끝 단위 앞의 형제 단위 전개 (항/호/목 접두).
                            macro_rules! expand_para_prefix {
                                () => {{
                                    if c_pn_n > MAX_ADDENDUM_SUB_RANGE {
                                        return Err(format!(
                                            "부칙 항 범위 전개 상한 초과: {}제1항부터 제{c_pn_n}항까지 (상한 {MAX_ADDENDUM_SUB_RANGE}개)",
                                            artlabel(&code)
                                        ));
                                    }
                                    for mp in 1..c_pn_n {
                                        reg_date!(
                                            code.clone(),
                                            mp.to_string(),
                                            String::new(),
                                            String::new()
                                        );
                                    }
                                }};
                            }
                            macro_rules! expand_mok_prefix {
                                () => {{
                                    if !mok_s.is_empty() {
                                        for i in 0..(c_mok_n - 1) {
                                            reg_date!(
                                                code.clone(),
                                                pn.clone(),
                                                item_s.clone(),
                                                GANADA[i as usize].to_string()
                                            );
                                        }
                                    }
                                }};
                            }
                            macro_rules! expand_item_prefix {
                                () => {{
                                    if !item_s.is_empty() {
                                        // 끝 호가 가지호면 본호와 본호 쪽 중간 가지
                                        // (의2..의(b-1))까지 전개·계수한다 (#127 NB-1).
                                        // i128 계산이라 i64::MAX 끝점에서도 넘침 없이
                                        // 상한 초과 명시 오류가 된다 (#127 NB-2).
                                        let branch_extra: i128 = if c_item_n.1 > 0 {
                                            1 + (c_item_n.1 as i128 - 2).max(0)
                                        } else {
                                            0
                                        };
                                        let total: i128 =
                                            c_item_n.0 as i128 - 1 + branch_extra + 1;
                                        if total > MAX_ADDENDUM_SUB_RANGE as i128 {
                                            return Err(format!(
                                                "부칙 호 범위 전개 상한 초과: {}제1호부터 {}까지 (상한 {MAX_ADDENDUM_SUB_RANGE}개)",
                                                artlabel(&code),
                                                item_label(c_item_n)
                                            ));
                                        }
                                        for mi in 1..c_item_n.0 {
                                            reg_date!(
                                                code.clone(),
                                                pn.clone(),
                                                mi.to_string(),
                                                String::new()
                                            );
                                        }
                                        if c_item_n.1 > 0 {
                                            reg_date!(
                                                code.clone(),
                                                pn.clone(),
                                                c_item_n.0.to_string(),
                                                String::new()
                                            );
                                            for s in 2..c_item_n.1 {
                                                reg_date!(
                                                    code.clone(),
                                                    pn.clone(),
                                                    format!("{}의{s}", c_item_n.0),
                                                    String::new()
                                                );
                                            }
                                        }
                                    }
                                    expand_mok_prefix!();
                                }};
                            }
                            let p_art_level =
                                p_pn.is_empty() && p_item.is_empty() && p_mok.is_empty();
                            let c_art_level =
                                pn.is_empty() && item_s.is_empty() && mok_s.is_empty();
                            // 중간 조 전개: 같은 본번호면 중간 가지조, 다르면 중간
                            // plain 조와 (끝점이 가지조면) 끝 본번호 plain 조와 그
                            // 본호 쪽 중간 가지조(의2..의(cs-1))까지 (#127 NB-1).
                            // 루프 좌표는 i128이라 i64::MAX 끝점에서도 넘치지
                            // 않는다 (#127 NB-2).
                            macro_rules! expand_middle_arts {
                                () => {{
                                    let middles: i128 = if pm == cm {
                                        (cs as i128 - ps.max(1) as i128 - 1).max(0)
                                    } else {
                                        (cm as i128 - pm as i128 - 1)
                                            + if cs > 0 {
                                                1 + (cs as i128 - 2).max(0)
                                            } else {
                                                0
                                            }
                                    };
                                    if middles + 2 > MAX_ADDENDUM_ART_RANGE as i128 {
                                        return Err(format!(
                                            "부칙 조 범위 전개 상한 초과: {}부터 {}까지 (상한 {MAX_ADDENDUM_ART_RANGE}개)",
                                            artlabel(p_code),
                                            artlabel(&code)
                                        ));
                                    }
                                    if pm == cm {
                                        for s in (ps.max(1) as i128 + 1)..(cs as i128) {
                                            reg_art!(cm, s);
                                        }
                                    } else {
                                        for n in (pm as i128 + 1)..(cm as i128) {
                                            reg_art!(n, 0);
                                        }
                                        if cs > 0 {
                                            reg_art!(cm, 0);
                                            for s in 2..(cs as i128) {
                                                reg_art!(cm, s);
                                            }
                                        }
                                    }
                                }};
                            }
                            if p_art_level && c_art_level {
                                expand_middle_arts!();
                            } else if *p_code == code {
                                if !p_pn.is_empty()
                                    && !pn.is_empty()
                                    && p_item.is_empty()
                                    && item_s.is_empty()
                                    && p_mok.is_empty()
                                    && mok_s.is_empty()
                                {
                                    if c_pn_n as i128 - p_pn_n as i128 + 1
                                        > MAX_ADDENDUM_SUB_RANGE as i128
                                    {
                                        return Err(format!(
                                            "부칙 항 범위 전개 상한 초과: {}제{p_pn_n}항부터 제{c_pn_n}항까지 (상한 {MAX_ADDENDUM_SUB_RANGE}개)",
                                            artlabel(&code)
                                        ));
                                    }
                                    for mp in (p_pn_n as i128 + 1)..(c_pn_n as i128) {
                                        reg_date!(
                                            code.clone(),
                                            mp.to_string(),
                                            String::new(),
                                            String::new()
                                        );
                                    }
                                } else if p_pn == &pn
                                    && !p_item.is_empty()
                                    && !item_s.is_empty()
                                    && p_mok.is_empty()
                                    && mok_s.is_empty()
                                {
                                    // 가지호 끝점 포함 호 범위 (#127 N2, NB-1).
                                    let middles: i128 = if p_item_n.0 == c_item_n.0 {
                                        (c_item_n.1 as i128 - p_item_n.1.max(1) as i128 - 1).max(0)
                                    } else {
                                        (c_item_n.0 as i128 - p_item_n.0 as i128 - 1)
                                            + if c_item_n.1 > 0 {
                                                1 + (c_item_n.1 as i128 - 2).max(0)
                                            } else {
                                                0
                                            }
                                    };
                                    if middles + 2 > MAX_ADDENDUM_SUB_RANGE as i128 {
                                        return Err(format!(
                                            "부칙 호 범위 전개 상한 초과: {}{}부터 {}까지 (상한 {MAX_ADDENDUM_SUB_RANGE}개)",
                                            artlabel(&code),
                                            item_label(p_item_n),
                                            item_label(c_item_n)
                                        ));
                                    }
                                    if p_item_n.0 == c_item_n.0 {
                                        for s in
                                            (p_item_n.1.max(1) as i128 + 1)..(c_item_n.1 as i128)
                                        {
                                            reg_date!(
                                                code.clone(),
                                                pn.clone(),
                                                format!("{}의{s}", c_item_n.0),
                                                String::new()
                                            );
                                        }
                                    } else {
                                        for mi in (p_item_n.0 + 1)..c_item_n.0 {
                                            reg_date!(
                                                code.clone(),
                                                pn.clone(),
                                                mi.to_string(),
                                                String::new()
                                            );
                                        }
                                        if c_item_n.1 > 0 {
                                            reg_date!(
                                                code.clone(),
                                                pn.clone(),
                                                c_item_n.0.to_string(),
                                                String::new()
                                            );
                                            for s in 2..c_item_n.1 {
                                                reg_date!(
                                                    code.clone(),
                                                    pn.clone(),
                                                    format!("{}의{s}", c_item_n.0),
                                                    String::new()
                                                );
                                            }
                                        }
                                    }
                                } else if p_pn == &pn
                                    && p_item == &item_s
                                    && !p_mok.is_empty()
                                    && !mok_s.is_empty()
                                {
                                    // 목 범위: 가나다 순서 중간 목 전개 (#127 N2).
                                    for i in p_mok_n..(c_mok_n - 1) {
                                        reg_date!(
                                            code.clone(),
                                            pn.clone(),
                                            item_s.clone(),
                                            GANADA[i as usize].to_string()
                                        );
                                    }
                                } else if p_pn == &pn
                                    && !p_item.is_empty()
                                    && !item_s.is_empty()
                                    && (!p_mok.is_empty() || !mok_s.is_empty())
                                {
                                    // 호를 건너는 목 범위: 중간 호 전체와 끝 호의
                                    // 끝 목 앞 목을 전개한다. 시작 호의 시작 목
                                    // 뒤 목 개수는 범위만으로 알 수 없는 잔여다.
                                    if p_item_n.0 != c_item_n.0 {
                                        let middles: i128 =
                                            (c_item_n.0 as i128 - p_item_n.0 as i128 - 1)
                                                + if c_item_n.1 > 0 {
                                                    1 + (c_item_n.1 as i128 - 2).max(0)
                                                } else {
                                                    0
                                                };
                                        if middles + 2 > MAX_ADDENDUM_SUB_RANGE as i128 {
                                            return Err(format!(
                                                "부칙 호 범위 전개 상한 초과: {}{}부터 {}까지 (상한 {MAX_ADDENDUM_SUB_RANGE}개)",
                                                artlabel(&code),
                                                item_label(p_item_n),
                                                item_label(c_item_n)
                                            ));
                                        }
                                        for mi in (p_item_n.0 + 1)..c_item_n.0 {
                                            reg_date!(
                                                code.clone(),
                                                pn.clone(),
                                                mi.to_string(),
                                                String::new()
                                            );
                                        }
                                        if c_item_n.1 > 0 {
                                            reg_date!(
                                                code.clone(),
                                                pn.clone(),
                                                c_item_n.0.to_string(),
                                                String::new()
                                            );
                                            for s in 2..c_item_n.1 {
                                                reg_date!(
                                                    code.clone(),
                                                    pn.clone(),
                                                    format!("{}의{s}", c_item_n.0),
                                                    String::new()
                                                );
                                            }
                                        }
                                    } else if c_item_n.1 > 0 {
                                        // 같은 본호 안 가지호 끝점의 중간 가지 (#127 NB-1).
                                        let middles: i128 =
                                            (c_item_n.1 as i128 - p_item_n.1.max(1) as i128 - 1)
                                                .max(0);
                                        if middles + 2 > MAX_ADDENDUM_SUB_RANGE as i128 {
                                            return Err(format!(
                                                "부칙 호 범위 전개 상한 초과: {}{}부터 {}까지 (상한 {MAX_ADDENDUM_SUB_RANGE}개)",
                                                artlabel(&code),
                                                item_label(p_item_n),
                                                item_label(c_item_n)
                                            ));
                                        }
                                        for s in
                                            (p_item_n.1.max(1) as i128 + 1)..(c_item_n.1 as i128)
                                        {
                                            reg_date!(
                                                code.clone(),
                                                pn.clone(),
                                                format!("{}의{s}", c_item_n.0),
                                                String::new()
                                            );
                                        }
                                    }
                                    expand_mok_prefix!();
                                } else if !p_pn.is_empty() && !pn.is_empty() && p_pn != &pn {
                                    // 항을 건너는 범위: 중간 항 전체와 끝 항의
                                    // 끝 호·목 앞 단위를 전개한다. 시작 항의
                                    // 시작 단위 뒤 개수는 알 수 없는 잔여다.
                                    if c_pn_n as i128 - p_pn_n as i128 + 1
                                        > MAX_ADDENDUM_SUB_RANGE as i128
                                    {
                                        return Err(format!(
                                            "부칙 항 범위 전개 상한 초과: {}제{p_pn_n}항부터 제{c_pn_n}항까지 (상한 {MAX_ADDENDUM_SUB_RANGE}개)",
                                            artlabel(&code)
                                        ));
                                    }
                                    for mp in (p_pn_n as i128 + 1)..(c_pn_n as i128) {
                                        reg_date!(
                                            code.clone(),
                                            mp.to_string(),
                                            String::new(),
                                            String::new()
                                        );
                                    }
                                    expand_item_prefix!();
                                } else if p_art_level {
                                    expand_para_prefix!();
                                    expand_item_prefix!();
                                } else if p_pn == &pn && p_item.is_empty() && !item_s.is_empty() {
                                    expand_item_prefix!();
                                } else if p_pn == &pn
                                    && p_item == &item_s
                                    && p_mok.is_empty()
                                    && !mok_s.is_empty()
                                {
                                    expand_mok_prefix!();
                                }
                                // 그 외 같은 조 상승 범위는 끝점이 등록되며,
                                // 중간 형제가 없거나 시작 쪽 이후 단위 개수를
                                // 범위만으로 알 수 없는 경우다 (위 잔여 주석).
                            } else {
                                // 교차 조 하위 단위 범위 (#127 N2): 중간 조 전체와
                                // 끝 조의 끝 단위 앞 항·호·목을 전개한다.
                                expand_middle_arts!();
                                expand_para_prefix!();
                                expand_item_prefix!();
                            }
                        }
                    }
                    if let Some(d) = dm {
                        ad.dates
                            .entry((code.clone(), pn.clone(), item_s.clone(), mok_s.clone()))
                            .or_default()
                            .insert(d.to_string());
                    }
                    if seen_refs.insert(code.clone()) {
                        ad.refs.push((code.clone(), q));
                    }
                    prev_unit = Some((am0.end(), code, cur_main, cur_sub, pn, item_s, mok_s));
                }
            }
            if let Some(&(_, last_other)) = heads.last() {
                other_law_art = last_other;
            }
        }
        Some(ad)
    };
    // 문언 신호는 현행 국가법령 본문에만 쓴다: 옛 판본과 보조 문서(별표·신구법·결정례 등)는
    // 인용 판정에서 검증 불가로 돌리는 문서라 날짜·반복어·인용 순서 신호를 결함으로 내지 않는다 (#841).
    let signal_out_of_scope = flag(&l.old_version, "old_version")?
        || match &l.doc {
            Value::String(d) if !d.is_empty() => {
                d == "eflaw_history"
                    || !matches!(
                        klaw_xml::kdocs::category_of(d),
                        Some(klaw_xml::kdocs::DocCategory::Statute)
                    )
            }
            _ => false,
        };
    let signals = if context || signal_out_of_scope {
        Vec::new()
    } else {
        let mut sarts = Vec::with_capacity(l.articles.len());
        for a in &l.articles {
            let mut paras = Vec::with_capacity(a.paras.len());
            for p in &a.paras {
                let mut items = Vec::with_capacity(p.items.len());
                for it in &p.items {
                    // 삭제된 호·목 본문은 문언 신호 대상이 아니다 (#839).
                    // 다만 호 번호는 자리 표지라 itemJump 판정에 남긴다 (#20):
                    // 본문만 비우고 번호·삭제 여부를 함께 넘긴다. 삭제된 항
                    // 번호와 같이, 번호 형식이 깨졌으면 명시 오류다.
                    if flag(&it.deleted, "호의 deleted")? {
                        items.push((Code::from_value(&it.no)?, String::new(), true));
                        continue;
                    }
                    let mut t = text_of(&it.text)?.to_string();
                    let mut first = true;
                    for sb in &it.subs {
                        if flag(&sb.deleted, "목의 deleted")? {
                            continue;
                        }
                        if first {
                            t.push(' ');
                            first = false;
                        } else {
                            t.push(' ');
                        }
                        t.push_str(text_of(&sb.text)?);
                    }
                    items.push((Code::from_value(&it.no)?, t, false));
                }
                paras.push(signals::SPara {
                    no: Code::from_value(&p.no)?,
                    deleted: flag(&p.deleted, "항의 deleted")?,
                    text: text_of(&p.text)?,
                    items,
                });
            }
            sarts.push(signals::SArt {
                code: Code::from_value(&a.code)?,
                deleted: flag(&a.deleted, "조의 deleted")?,
                no_sem: flag(&a.no_sem, "조의 no_sem")?,
                text: text_of(&a.text)?,
                paras,
            });
        }
        signals::signal_faults(&l.id, &l.name, &sarts, &l.add_signals)?
    };
    let doc = match &l.doc {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::String(s) => Some(s.clone()),
        other => return Err(format!("doc 가 문자열이 아니다: {other}")),
    };
    let doc_date_raw = edition_text(&l.doc_date, "법령 doc_date")?;
    let doc_date = digits_only(&doc_date_raw);
    let reg_date = digits_only(text_of(&l.reg_date)?);
    let effective_raw = edition_text(&l.effective, "법령 effective")?;
    let eff_digits = digits_only(&effective_raw);
    let kind = match &l.kind {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => return Err(format!("kind 가 문자열이 아니다: {other}")),
    };
    let mst = edition_text(&l.mst, "법령 mst")?;
    let prom_date = edition_text(&l.prom_date, "법령 prom_date")?;
    let periods = if context || l.eff_clause.is_null() {
        vec![]
    } else {
        period_faults_for_law(&l.id, &l.name, &l.eff_clause, date)?
    };
    let expiries = if context || l.expiry.is_null() {
        vec![]
    } else {
        expiry_faults_for_law(&l.id, &l.name, &l.expiry, date)?
    };
    Ok(Law {
        signals,
        periods,
        expiries,
        base_date: text_of(&l.base_date)?.to_string(),
        doc,
        doc_date,
        reg_date,
        old_version,
        eff_digits,
        kind,
        mst,
        effective_raw,
        doc_date_raw,
        prom_date,
        id: l.id,
        name: l.name,
        context,
        leff: after(&l.effective, date)?,
        have,
        annex_unsure,
        annex_known,
        arts,
        add,
    })
}

fn p_days_in(y: i64, m: i64) -> i64 {
    const D: [i64; 12] = [31, 0, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if m == 2 {
        let leap = y.rem_euclid(4) == 0 && (y.rem_euclid(100) != 0 || y.rem_euclid(400) == 0);
        return if leap { 29 } else { 28 };
    }
    if (1..=12).contains(&m) {
        D[(m - 1) as usize]
    } else {
        0
    }
}

fn p_valid((y, m, d): (i64, i64, i64)) -> bool {
    1 <= y && (1..=12).contains(&m) && (1..=p_days_in(y, m)).contains(&d)
}

fn p_succ((y, m, d): (i64, i64, i64)) -> (i64, i64, i64) {
    if !p_valid((y, m, d)) {
        (0, 0, 0)
    } else if d < p_days_in(y, m) {
        (y, m, d + 1)
    } else if m < 12 {
        (y, m + 1, 1)
    } else {
        (y + 1, 1, 1)
    }
}

fn p_pred((y, m, d): (i64, i64, i64)) -> (i64, i64, i64) {
    if !p_valid((y, m, d)) {
        (0, 0, 0)
    } else if 1 < d {
        (y, m, d - 1)
    } else if 1 < m {
        (y, m - 1, p_days_in(y, m - 1))
    } else if 1 < y {
        (y - 1, 12, 31)
    } else {
        (0, 0, 0)
    }
}

fn p_add_days(n: i64, mut x: (i64, i64, i64)) -> (i64, i64, i64) {
    if n <= 0 {
        return if p_valid(x) { x } else { (0, 0, 0) };
    }
    for _ in 0..n {
        x = p_succ(x);
        if x == (0, 0, 0) {
            break;
        }
    }
    x
}

fn p_month_end((y, m, d): (i64, i64, i64), k: i64) -> (i64, i64, i64) {
    if k <= 0 || !p_valid((y, m, d)) {
        return (0, 0, 0);
    }
    let t = m - 1 + k;
    let cy = y + t.div_euclid(12);
    let cm = t.rem_euclid(12) + 1;
    let dm = p_days_in(cy, cm);
    if d <= dm {
        p_pred((cy, cm, d))
    } else {
        (cy, cm, dm)
    }
}

fn p_expiry(s: (i64, i64, i64), n: i64, unit: &str) -> (i64, i64, i64) {
    if n <= 0 || !p_valid(s) {
        return (0, 0, 0);
    }
    // 알 수 없는 단위를 연 단위로 접지 않는다. 호출부는 단위를 먼저 명시 오류로 거부하고,
    // 여기서도 (0, 0, 0) 거부 표지로 돌려 오타가 12배 기간이 되지 않게 한다.
    match unit {
        "days" => p_add_days(n - 1, s),
        "months" => p_month_end(s, n),
        "years" => p_month_end(s, 12 * n),
        _ => (0, 0, 0),
    }
}

fn check_unit(unit: &str, what: &str) -> R<()> {
    if matches!(unit, "days" | "months" | "years") {
        Ok(())
    } else {
        Err(format!(
            "{what} 단위를 알 수 없다: '{unit}' (days/months/years 필요)"
        ))
    }
}

fn p_elapsed_day(p: (i64, i64, i64), n: i64, unit: &str) -> (i64, i64, i64) {
    if n <= 0 || !p_valid(p) {
        (0, 0, 0)
    } else {
        p_succ(p_expiry(p_succ(p), n, unit))
    }
}

fn p_last_day(p: (i64, i64, i64), n: i64, unit: &str, zero_hour: bool) -> (i64, i64, i64) {
    let start = if !p_valid(p) {
        (0, 0, 0)
    } else if zero_hour {
        p
    } else {
        p_succ(p)
    };
    p_expiry(start, n, unit)
}

fn p_before(x: (i64, i64, i64), y: (i64, i64, i64)) -> bool {
    p_valid(x) && p_valid(y) && x < y
}

fn d8_tuple(date: &str) -> Option<(i64, i64, i64)> {
    let d = digits_only(date);
    if d.len() == 8 {
        let y: i64 = d[0..4].parse().ok()?;
        let m: i64 = d[4..6].parse().ok()?;
        let day: i64 = d[6..8].parse().ok()?;
        if p_valid((y, m, day)) {
            return Some((y, m, day));
        }
    }
    None
}

/// CLI 날짜 인자 검증 (#634, #766): 빈 문자열은 날짜 없음으로 허용하고, 값이 주어지면
/// `YYYYMMDD` 또는 `YYYY-MM-DD` 꼴의 유효 달력 날짜만 통과시킨다.
/// 숫자 8개만 모이면 통과하던 옛 판은 `2 0 2 6 0 1 0 2`·`2026--01--02` 까지 받았다.
pub fn parse_date_arg(raw: &str, what: &str) -> R<String> {
    let t = raw.trim();
    if t.is_empty() {
        return Ok(String::new());
    }
    let b = t.as_bytes();
    let d = if b.len() == 8 && b.iter().all(u8::is_ascii_digit) {
        t.to_string()
    } else if b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..].iter().all(u8::is_ascii_digit)
    {
        format!("{}{}{}", &t[0..4], &t[5..7], &t[8..10])
    } else {
        return Err(format!(
            "유효하지 않은 {what}: '{raw}' (YYYYMMDD 또는 YYYY-MM-DD 필요)"
        ));
    };
    if d8_tuple(&d).is_none() {
        return Err(format!(
            "유효하지 않은 {what}: '{raw}' (유효한 달력 날짜가 아니다)"
        ));
    }
    Ok(d)
}

/// CLI `--date` 기준일
pub fn parse_basis_date(raw: &str) -> R<String> {
    parse_date_arg(raw, "기준일(--date)")
}

fn ymd_from_val(v: &Value) -> R<(i64, i64, i64)> {
    let a = v.as_array().ok_or("eff_clause date is not array")?;
    if a.len() != 3 {
        return Err("eff_clause date len != 3".into());
    }
    Ok((
        a[0].as_i64().ok_or("y")?,
        a[1].as_i64().ok_or("m")?,
        a[2].as_i64().ok_or("d")?,
    ))
}

/// 날짜 칸을 읽고 달력 유효성까지 한곳에서 검사한다. 무효 날짜를 거짓 결함으로 내거나
/// 침묵으로 건너뛰지 않고, 어느 칸이 왜 무효인지 명시 오류로 드러낸다.
fn ymd_valid_from_val(v: &Value, what: &str) -> R<(i64, i64, i64)> {
    let ymd = ymd_from_val(v).map_err(|e| format!("{what}: {e}"))?;
    if p_valid(ymd) {
        Ok(ymd)
    } else {
        Err(format!(
            "{what}가 유효한 달력 날짜가 아니다: [{}, {}, {}]",
            ymd.0, ymd.1, ymd.2
        ))
    }
}

fn ymd_val((y, m, d): (i64, i64, i64)) -> Value {
    serde_json::json!([y, m, d])
}

fn fmt_ymd((y, m, d): (i64, i64, i64)) -> String {
    format!("{y}.{m}.{d}.")
}

fn period_faults_for_law(law_id: &str, law_name: &str, c: &Value, date: &str) -> R<Vec<Obj>> {
    let mut out = Vec::new();
    let basis = d8_tuple(date);
    let prom = ymd_valid_from_val(c.get("prom").ok_or("eff_clause.prom")?, "eff_clause.prom")?;
    let eff = ymd_valid_from_val(c.get("eff").ok_or("eff_clause.eff")?, "eff_clause.eff")?;
    let form = match c.get("form") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(other) => return Err(format!("eff_clause.form 이 문자열이 아니다: {other}")),
    };
    let mut computed_eff: Option<(i64, i64, i64)> = None;
    if let Some(form) = form {
        let (exp, how) = if form == "elapsed" {
            let n = c.get("n").and_then(|v| v.as_i64()).ok_or("eff_clause.n")?;
            if !(1..=100_000).contains(&n) {
                return Err(format!("eff_clause.n 범위 밖: {n}"));
            }
            let unit = c
                .get("unit")
                .and_then(|v| v.as_str())
                .ok_or("eff_clause.unit")?;
            check_unit(unit, "eff_clause.unit")?;
            (p_elapsed_day(prom, n, unit), "elapsed")
        } else if form == "date" {
            (
                ymd_valid_from_val(c.get("date").ok_or("eff_clause.date")?, "eff_clause.date")?,
                "date",
            )
        } else if form == "prom" {
            (prom, "prom")
        } else {
            return Err(format!(
                "eff_clause.form 을 알 수 없다: '{form}' (elapsed/date/prom 필요)"
            ));
        };
        computed_eff = Some(exp);
        let proviso = match c.get("proviso") {
            None => false,
            Some(v) => flag(v, "eff_clause.proviso")?,
        };
        // prom·eff·date·n·unit 을 위에서 모두 검증했으므로 exp 가 (0, 0, 0) 거부 표지로
        // 접히는 경우는 없고, 불일치는 그대로 결함으로 나간다.
        if exp != eff {
            let txt = c.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let mut msg = format!(
                "부칙 '{}'에 따른 시행일은 {}{}인데 법령정보 시행일자는 {}이다",
                txt,
                fmt_ymd(exp),
                if how == "elapsed" {
                    "(민법 제157조·제160조로 계산)"
                } else {
                    ""
                },
                fmt_ymd(eff)
            );
            let mut fields = vec![
                ("grade", s("M")),
                ("law", s(law_id)),
                ("law_name", s(law_name)),
                ("art", Value::from(0)),
                ("para", Value::from(0)),
                ("item", Value::from(0)),
                ("kind", s("effectiveDate")),
                ("form", s(how)),
                ("prom", ymd_val(prom)),
                ("eff", ymd_val(eff)),
                ("expect", ymd_val(exp)),
                ("proviso", Value::from(proviso)),
                ("quote", s(txt)),
                ("msg", s("")),
                ("meta_is_prom", Value::from(eff == prom)),
            ];
            if how == "elapsed" {
                let n = c.get("n").and_then(|v| v.as_i64()).unwrap_or(0);
                let unit = c.get("unit").and_then(|v| v.as_str()).unwrap_or("days");
                let fdc = p_succ(p_expiry(prom, n, unit)) == eff;
                if fdc {
                    msg.push_str(". 초일을 산입해 세면 시행일자와 같다");
                }
                fields.push(("n", Value::from(n)));
                fields.push(("unit", s(unit)));
                fields.push(("first_day_counted", Value::from(fdc)));
            }
            for (k, v) in fields.iter_mut() {
                if *k == "msg" {
                    *v = s(&msg);
                }
            }
            out.push(obj(fields));
        }
    }
    // valid 칸이 있으면 기준일이 없어도 먼저 검증한다. 없는 칸·범위 밖 n·알 수 없는
    // 단위/시작점을 기본값으로 접어 침묵 통과시키지 않는다.
    let valid = match c.get("valid") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let v = v
                .as_object()
                .ok_or_else(|| format!("eff_clause.valid 가 객체가 아니다: {v}"))?;
            let from = v
                .get("from")
                .and_then(|x| x.as_str())
                .ok_or("eff_clause.valid.from")?;
            if !matches!(from, "공포" | "발령" | "시행") {
                return Err(format!(
                    "eff_clause.valid.from 을 알 수 없다: '{from}' (공포/발령/시행 필요)"
                ));
            }
            let n = v
                .get("n")
                .and_then(|x| x.as_i64())
                .ok_or("eff_clause.valid.n")?;
            if !(1..=10_000).contains(&n) {
                return Err(format!("eff_clause.valid.n 범위 밖: {n}"));
            }
            let unit = v
                .get("unit")
                .and_then(|x| x.as_str())
                .ok_or("eff_clause.valid.unit")?;
            check_unit(unit, "eff_clause.valid.unit")?;
            let txt = v.get("text").and_then(|x| x.as_str()).unwrap_or("");
            Some((from, n, unit, txt))
        }
    };
    if let (Some((from, n, unit, txt)), Some(b)) = (valid, basis) {
        // "시행한 날부터"의 시작점은 부칙이 정한 시행일이다. 법령정보의 시행일자와 어긋나면
        // (effectiveDate 결함이 나는 경우) 메타데이터 쪽으로 기울지 않고 부칙 계산값을 쓴다 (#843).
        // form 이 없으면 부칙이 계산한 시행일이 없으므로 메타데이터 시행일자를 쓴다.
        let start = if from == "시행" {
            computed_eff.unwrap_or(eff)
        } else {
            prom
        };
        let e0 = p_last_day(start, n, unit, false);
        let e1 = p_last_day(start, n, unit, true);
        if p_before(e0, b) && p_before(e1, b) {
            out.push(obj(vec![
                ("grade", s("M")),
                ("law", s(law_id)),
                ("law_name", s(law_name)),
                ("art", Value::from(0)),
                ("para", Value::from(0)),
                ("item", Value::from(0)),
                ("kind", s("validityExpired")),
                ("start", ymd_val(start)),
                ("n", Value::from(n)),
                ("unit", s(unit)),
                ("basis", ymd_val(b)),
                (
                    "ends",
                    serde_json::json!([[e0.0, e0.1, e0.2], [e1.0, e1.1, e1.2]]),
                ),
                ("quote", s(txt)),
                (
                    "msg",
                    s(&format!(
                        "부칙 '{}'의 기간이 기준일 {} 전에 끝났다(초일 불산입 {}, 산입 {})",
                        txt,
                        fmt_ymd(b),
                        fmt_ymd(e0),
                        fmt_ymd(e1)
                    )),
                ),
            ]));
        }
    }
    Ok(out)
}

fn expiry_faults_for_law(law_id: &str, law_name: &str, exp: &Value, date: &str) -> R<Vec<Obj>> {
    let mut out = Vec::new();
    let eobj = exp
        .as_object()
        .ok_or_else(|| format!("expiry 가 객체가 아니다: {exp}"))?;
    let targets = match eobj.get("targets") {
        Some(Value::Array(a)) => a,
        None => return Err("expiry.targets 가 없다".into()),
        Some(Value::Null) => return Err("expiry.targets 가 null 이다(목록이어야 한다)".into()),
        Some(other) => return Err(format!("expiry.targets 가 목록이 아니다: {other}")),
    };
    // 기준일이 없어도 대상 칸은 먼저 검증한다. 무효 expires·prom·mark 를 만료 아님/
    // 개정 표시 없음으로 접어 침묵 통과시키지 않는다.
    // 대상 칸은 생산자 계약(art·para·item·expires·prom·mark·quote)만 받는다.
    // grade·kind·law·law_name 같은 결함 정체성 칸이나 모르는 칸이 섞이면 결함
    // 객체에 그대로 덮어써져 등급·종류·법령이 변조되므로 명시 오류다 (#24).
    const TARGET_KEYS: [&str; 7] = ["art", "para", "item", "expires", "prom", "mark", "quote"];
    let mut checked = Vec::with_capacity(targets.len());
    for t in targets {
        let tobj = t
            .as_object()
            .ok_or_else(|| format!("expiry.targets 항목이 객체가 아니다: {t}"))?;
        for k in tobj.keys() {
            if !TARGET_KEYS.contains(&k.as_str()) {
                return Err(format!(
                    "expiry.targets 항목에 허용되지 않은 칸 '{k}'가 있다(결함 등급·종류·법령 칸은 덮어쓸 수 없다)"
                ));
            }
        }
        let art = Code::from_value(tobj.get("art").ok_or("expiry.art")?)?;
        let para = Code::from_value(tobj.get("para").ok_or("expiry.para")?)?;
        let item = Code::from_value(tobj.get("item").ok_or("expiry.item")?)?;
        if let Some(q) = tobj.get("quote") {
            if !q.is_string() {
                return Err(format!("expiry.quote 가 문자열이 아니다: {q}"));
            }
        }
        let expires = ymd_valid_from_val(
            tobj.get("expires").ok_or("expiry.expires")?,
            "expiry.expires",
        )?;
        let prom = ymd_valid_from_val(tobj.get("prom").ok_or("expiry.prom")?, "expiry.prom")?;
        // mark 는 생산자에서 Option<[연, 월, 일]> 이다. 없음 표지(null·false·빈 목록·빈
        // 문자열)만 개정 표시 없음으로 보고, 그 밖의 값은 유효 날짜여야 한다.
        let mark_ok = match tobj.get("mark") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => true,
            Some(Value::Array(a)) if a.is_empty() => true,
            Some(Value::String(s)) if s.is_empty() => true,
            Some(mv) => !p_before(prom, ymd_valid_from_val(mv, "expiry.mark")?),
        };
        checked.push((tobj, expires, prom, mark_ok, art, para, item));
    }
    let Some(basis) = d8_tuple(date) else {
        return Ok(out);
    };
    for (tobj, expires, prom, mark_ok, art, para, item) in checked {
        if !p_before(expires, basis) {
            continue;
        }
        if !mark_ok {
            continue;
        }
        let mut lab = artlabel(&art);
        if para.nz() {
            lab.push_str(&format!("제{}항", para));
        }
        if item.nz() {
            lab.push_str(&itemlabel(&item));
        }
        let mut m = obj(vec![
            ("grade", s("M")),
            ("kind", s("provisionExpired")),
            ("law", s(law_id)),
            ("law_name", s(law_name)),
        ]);
        // 위에서 허용 칸만 남겼음을 검증했지만, 복사도 허용 목록으로 한 번 더
        // 좁혀 결함 정체성 칸이 어떤 경로로도 덮어써지지 않게 한다.
        for (k, v) in tobj {
            if TARGET_KEYS.contains(&k.as_str()) {
                m.insert(k.clone(), v.clone());
            }
        }
        m.insert("basis".into(), ymd_val(basis));
        m.insert(
            "msg".into(),
            s(&format!(
                "부칙({})이 정한 {}의 효력 기한 {}이 기준일 {} 전에 지났고, 그 조항이 본문에 있다",
                fmt_ymd(prom),
                lab,
                fmt_ymd(expires),
                fmt_ymd(basis)
            )),
        );
        out.push(m);
    }
    Ok(out)
}

// ------------------------------------------------------------ 검사

pub struct Checker {
    pub laws: Vec<Law>,
    /// `laws[i]` 별 구조·시효·메타 결정적 SHA-256 지문 (`#39`, `nb-2`: 캐시 활성 경로에서만 지연 1회 계산)
    law_structural_shas: Vec<std::sync::OnceLock<String>>,
    /// `byid`: 법령 ID → 위치 (같은 ID 가 둘이면 나중 것, 파이썬 dict 와 같다)
    pub(crate) byid: HashMap<String, usize>,
    /// `byname`·`byname_chk`: norm(이름) → 위치 (나중 것)
    pub(crate) byname: HashMap<String, usize>,
    /// 정리한 기준일 (YYYYMMDD 또는 "")
    pub date: String,
    /// 같은 ID 로 두 번 온 법령 (#766: 침묵으로 하나로 접히지 않게 알린다)
    pub dup_ids: Vec<String>,
    /// 같은 정규화 이름으로 서로 다른 법령이 온 이름 (#24: 이름 조회는 나중
    /// 것이 차지하므로, 충돌을 기록하지 않으면 위임·대안·헌재 대상 해소가
    /// 침묵으로 나중 법령으로 간다). 집합 기준으로 실법령이 둘이거나 실법령
    /// 없이 문맥 전용만 둘인 이름만 세고, 문맥 전용 뼈대와 실법령의 동명은
    /// 실법령이 이기는 의도된 겹침이라 세지 않는다.
    pub dup_names: Vec<String>,
}

/// 인용 하나의 대상 항·호·목
struct Want {
    para: Code,
    item: Code,
    mok: Code,
}

fn art_matches(a: &Art, w: &Want) -> bool {
    if a.deleted {
        return false;
    }
    if w.mok.nz() && !w.item.nz() {
        return false;
    }
    if w.para.nz() {
        let mut any = false;
        let mut all_del = true;
        for p in a.paras.iter().filter(|p| para_no_matches(a, p, &w.para)) {
            any = true;
            all_del &= p.deleted;
        }
        if !any || all_del {
            return false;
        }
    }
    let pool = || {
        a.paras
            .iter()
            .filter(|p| !p.deleted && para_no_matches(a, p, &w.para))
    };
    if w.item.nz() && !pool().any(|p| p.items.iter().any(|i| !i.deleted && i.no == w.item)) {
        return false;
    }
    if w.mok.nz()
        && w.item.nz()
        && !pool().any(|p| {
            p.items
                .iter()
                .filter(|i| !i.deleted && i.no == w.item)
                .any(|i| i.subs.iter().any(|s| !s.deleted && s.no == w.mok))
        })
    {
        return false;
    }
    true
}

/// 인용한 항 번호가 이 항에 맞는가 (#24).
///
/// 항이 하나뿐인 조문은 원문에 항 번호(`①`…)를 매기지 않는다(항 번호 0).
/// 그 유일한 항을 `제N조제1항`으로 인용하면 조문에 맞는 항이 있는 것이므로
/// 해소한다. 첫 항에만 번호 표지가 없고 뒤 항이 `②`부터 매겨진 조문도
/// 마찬가지다: 번호 없는 첫 항이 곧 제1항이다. 다만 번호 있는 제1항이 따로
/// 있거나(앞의 무번호 항은 도입부), 무번호 항이 여럿이거나, 무번호 항이 첫
/// 항이 아니면 제1항으로 보지 않는다. 번호가 있는 단일 항을 다른 번호로
/// 부르거나 제2항 이상을 부르면 종전대로 맞지 않는다.
fn para_no_matches(a: &Art, p: &Para, want: &Code) -> bool {
    if !want.nz() {
        return true;
    }
    if p.no == *want {
        return true;
    }
    *want == Code::S(1)
        && p.no == Code::S(0)
        && a.paras.first().is_some_and(|f| std::ptr::eq(f, p))
        && a.paras[1..].iter().all(|q| q.no >= Code::S(2))
}

fn mok_char(mok: &Code) -> R<&'static str> {
    let mv = mok.small().unwrap_or(i64::MAX);
    let n = GANADA.len() as i64;
    if (1..=n).contains(&mv) {
        Ok(GANADA[(mv - 1) as usize])
    } else if (-(n - 1)..=0).contains(&mv) {
        Ok(GANADA[(n + mv - 1) as usize]) // 파이썬 음수 첨자
    } else {
        Err(format!("IndexError: GANADA[{mok} - 1]"))
    }
}

fn get<'a>(o: &'a Obj, k: &str) -> R<&'a Value> {
    o.get(k).ok_or_else(|| format!("KeyError: {k}"))
}
fn get_str<'a>(o: &'a Obj, k: &str) -> R<&'a str> {
    get(o, k)?
        .as_str()
        .ok_or_else(|| format!("{k} 가 문자열이 아니다"))
}
fn get_code(o: &Obj, k: &str) -> R<Code> {
    Code::from_value(get(o, k)?)
}
/// `f.get(k)` 를 번호로 (없거나 None 이면 None)
fn opt_code(o: &Obj, k: &str) -> R<Option<Code>> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => Code::from_value(v).map(Some),
    }
}
fn opt_flag(o: &Obj, k: &str) -> R<bool> {
    match o.get(k) {
        None => Ok(false),
        Some(v) => flag(v, k),
    }
}
fn opt_str<'a>(o: &'a Obj, k: &str) -> R<Option<&'a str>> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(other) => Err(format!("{k} 가 문자열이 아니다: {other}")),
    }
}

pub(crate) fn obj(pairs: Vec<(&str, Value)>) -> Obj {
    let mut m = Obj::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    m
}
pub(crate) fn s(x: &str) -> Value {
    Value::String(x.to_string())
}

/// 준용 그래프의 꼭짓점 (법, 조, 항, 호). 법이 None 이면 None.
/// klaw-sem 전파의 간선 노드 `(law, art, para, item)` 와 같은 단위다 (#846).
pub type Node = (Option<String>, Code, Code, Code);

/// 인용 하나를 처리한 결과
pub struct RefOut {
    pub fault: Option<Obj>,
    pub ok: bool,
    /// `(r["src"], r["dst"], r["dst_art"])` (dst 가 참일 때)
    pub recv: Option<(String, String, Code)>,
    /// 준용 간선 `(src, src_art, src_para) → (dst, dst_art, dst_para)` (요청했을 때만)
    pub jun: Option<(Node, Node)>,
}

pub fn jun_nodes(r: &Obj) -> R<(Node, Node)> {
    let law = |k: &str| -> R<Option<String>> {
        Ok(match get(r, k)? {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            v => return Err(format!("{k} 가 문자열이 아니다: {v}")),
        })
    };
    Ok((
        (
            law("src")?,
            get_code(r, "src_art")?,
            get_code(r, "src_para")?,
            get_code(r, "src_item")?,
        ),
        (
            law("dst")?,
            get_code(r, "dst_art")?,
            get_code(r, "dst_para")?,
            get_code(r, "dst_item")?,
        ),
    ))
}

/// `deleg` 한 줄을 검사한 결과 (#846)
pub enum DelegOutcome {
    /// 대통령령 위임이 아닌 행(총리령·부령·조례·규칙·고시 등) — 검사하지 않는다.
    NonDecree,
    /// 「법령명 시행령」이 코퍼스에 없다.
    NoChildLaw,
    /// 「법령명 시행령」이 문맥 전용 법령으로만 있다.
    ChildContext,
    /// 시행령이 위임 조문을 인용한다(수신 완료).
    Received,
    /// 시행령이 위임 조문을 인용하지 않는다(결함 포함).
    Unreceived(Obj),
}

/// 결함 메시지 문구를 한 곳에서만 정의한다(#216 검증 validNB-2, #232 검증 validNB-1).
/// `format!` 은 리터럴 형식 문자열만 받으므로 플레이스홀더를 치환해 렌더한다.
const DANGLING_PARA_MSG_FMT: &str = "{al}에는 제{para}항이 없다 (항 {mx}개)";
/// `danglingArticle` 문구. 조문이 아예 없는 경우(None)와 빈 벡터인 경우(empty)가
/// 같은 문자열을 공유하므로 한 곳에서만 정의한다(#232 검증 validNB-1).
const DANGLING_ARTICLE_MSG_FMT: &str = "「{dname}」 {al}는 없다";
/// `copySplit` 문구. 항·호·목 분기의 세 site 가 같은 문자열을 공유한다(#232 validNB-1).
const COPY_SPLIT_MSG_FMT: &str =
    "{al}의 같은 번호 사본이 여럿이고 항·호·목 조건을 한 사본이 모두 만족하지 않는다";

/// `FMT` 의 `{key}` 플레이스홀더를 한 번만 치환한다.
/// 치환값 안에 다른 플레이스홀더가 섞여 있어도 재치환되지 않는다 — 사슬식
/// `replace` 의 연쇄 치환 함정을 구조적으로 차단한다(#232 검증 반례 프로브).
fn fill_msg(fmt: &str, vals: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(fmt.len());
    let mut rest = fmt;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        match rest.find('}') {
            Some(j) => match vals.iter().find(|(k, _)| *k == &rest[..j]) {
                Some((_, v)) => {
                    out.push_str(v);
                    rest = &rest[j + 1..];
                }
                // 알 수 없는 플레이스홀더는 그대로 둔다(연쇄 치환 없음).
                None => out.push('{'),
            },
            // 닫는 중괄호가 없으면 남은 문자열을 그대로 붙인다.
            None => {
                out.push('{');
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

fn dangling_para_msg(al: &str, para: &Code, mx: usize) -> String {
    fill_msg(
        DANGLING_PARA_MSG_FMT,
        &[
            ("al", al.to_string()),
            ("para", para.to_string()),
            ("mx", mx.to_string()),
        ],
    )
}

fn dangling_article_msg(dname: &str, al: &str) -> String {
    fill_msg(
        DANGLING_ARTICLE_MSG_FMT,
        &[("dname", dname.to_string()), ("al", al.to_string())],
    )
}

fn copy_split_msg(al: &str) -> String {
    fill_msg(COPY_SPLIT_MSG_FMT, &[("al", al.to_string())])
}

impl Checker {
    pub fn new(laws: Vec<Law>, date: String) -> Checker {
        // 동일 ID 중복 법령을 정규화(비문맥 우선, 같은 성격이면 후행 유지)해 이중 계수와 중복 결함을 막는다 (#634).
        let mut deduped: Vec<Law> = Vec::with_capacity(laws.len());
        let mut byid: HashMap<String, usize> = HashMap::with_capacity(laws.len());
        let mut dup_ids: Vec<String> = Vec::new();
        for l in laws {
            if let Some(&idx) = byid.get(&l.id) {
                if !dup_ids.iter().any(|d| d == &l.id) {
                    dup_ids.push(l.id.clone());
                }
                if !l.context || deduped[idx].context {
                    deduped[idx] = l;
                }
            } else {
                byid.insert(l.id.clone(), deduped.len());
                deduped.push(l);
            }
        }
        // 동명 충돌은 집합 기준으로 센다 (#24): 실법령이 둘이면 나중 실법령이,
        // 실법령 없이 문맥 전용만 둘이면 나중 문맥 전용이 이름 조회를 차지한다.
        // 현재 보유자와 비교하면 문맥 전용 둘 뒤에 실법령이 오는 순서에서만
        // 세어 같은 집합이라도 입력 순서에 따라 통계가 뒤집힌다 (INV-06).
        // deduped 는 ID 가 유일하므로 이는 서로 다른 법령의 동명 충돌이다.
        let mut name_counts: IndexMap<String, (usize, usize)> = IndexMap::new();
        for l in &deduped {
            let e = name_counts.entry(norm(&l.name)).or_default();
            if l.context {
                e.1 += 1;
            } else {
                e.0 += 1;
            }
        }
        let dup_names: Vec<String> = name_counts
            .into_iter()
            .filter(|(_, (real, ctx))| *real >= 2 || (*real == 0 && *ctx >= 2))
            .map(|(k, _)| k)
            .collect();
        let mut byname: HashMap<String, usize> = HashMap::new();
        for (i, l) in deduped.iter().enumerate() {
            let k = norm(&l.name);
            let keep_existing = byname
                .get(&k)
                .is_some_and(|&prev| !deduped[prev].context && l.context);
            if !keep_existing {
                byname.insert(k, i);
            }
        }
        let law_structural_shas: Vec<std::sync::OnceLock<String>> = (0..deduped.len())
            .map(|_| std::sync::OnceLock::new())
            .collect();
        Checker {
            laws: deduped,
            law_structural_shas,
            byid,
            byname,
            date,
            dup_ids,
            dup_names,
        }
    }

    /// 현재까지 지연 계산된 법령 구조 SHA-256 건수 (`nb-2` 비캐시 경로 0건 검증용).
    pub fn computed_structural_sha_count(&self) -> usize {
        self.law_structural_shas
            .iter()
            .filter(|cell| cell.get().is_some())
            .count()
    }

    /// `byid` 기준 법령 `id` 의 구조 SHA-256 지문 (`#39`, 최초 조회 시 1회 계산).
    pub fn law_structural_sha_by_id(&self, id: &str) -> Option<&str> {
        self.byid.get(id).map(|&i| {
            self.law_structural_shas[i]
                .get_or_init(|| self.laws[i].structural_sha256())
                .as_str()
        })
    }

    /// 정규화된 법령명(`norm_law_name`) 기준 `(대상 법령 ID, 구조 SHA-256 지문)` (`#39` `alts` 대안 해소 증인용).
    pub fn law_by_norm_name_sha(&self, norm_name: &str) -> Option<(&str, &str)> {
        self.byname.get(norm_name).map(|&i| {
            (
                self.laws[i].id.as_str(),
                self.law_structural_shas[i]
                    .get_or_init(|| self.laws[i].structural_sha256())
                    .as_str(),
            )
        })
    }

    pub fn norm_law_name(name: &str) -> String {
        norm(name)
    }

    /// `idx[id]` (= byid 가 가리키는 법령의 조 표)
    pub(crate) fn idx(&self, id: &str) -> Option<&IndexMap<Code, Vec<Art>>> {
        self.byid.get(id).map(|&i| &self.laws[i].arts)
    }

    fn ref_resolves(&self, dst: &str, w: &Want, art: &Code) -> bool {
        self.idx(dst)
            .and_then(|a| a.get(art))
            .is_some_and(|arts| arts.iter().any(|a| art_matches(a, w)))
    }

    /// `_art_after(law_id, code)`
    fn art_after(&self, law_id: &str, code: &Option<Code>) -> String {
        match code {
            Some(c) if c.nz() => self
                .idx(law_id)
                .and_then(|a| a.get(c))
                .map(|arts| {
                    arts.iter()
                        .map(|a| a.aeff.clone())
                        .max()
                        .unwrap_or_default()
                })
                .unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// 기준일 단계: A 결함의 출처·대상 판본이나 조의 시행일이 기준일보다 뒤면 M 으로 내린다 (#136).
    /// 파이썬은 앞의 결함을 모두 모은 뒤 한 번에 돌지만, 결함마다 따로 정해지므로 만들 때 바로 적용한다.
    fn date_adjust(&self, f: &mut Obj) -> R<()> {
        if self.date.is_empty() || f.get("grade").and_then(|g| g.as_str()) != Some("A") {
            return Ok(());
        }
        let mut why: Vec<String> = Vec::new();
        for (side, lk, ck) in [("src", "law", "art"), ("dst", "dst", "dst_art")] {
            let lid = match f.get(lk) {
                Some(v) if truthy(v) => match v.as_str() {
                    Some(s) => s.to_string(),
                    None => continue, // 문자열이 아닌 ID 는 byid 에 없다
                },
                _ => continue,
            };
            let Some(&li) = self.byid.get(&lid) else {
                continue;
            };
            let code = opt_code(f, ck)?;
            let who = if side == "src" { "출처" } else { "대상" };
            let eff = &self.laws[li].leff;
            if !eff.is_empty() {
                f.insert(format!("{side}_effective"), s(eff));
                why.push(format!("{who} 판본 시행일 {eff}"));
            }
            let aeff = self.art_after(&lid, &code);
            if !aeff.is_empty() {
                f.insert(format!("{side}_art_effective"), s(&aeff));
                why.push(format!(
                    "{who} {} 시행일 {aeff}",
                    artlabel(code.as_ref().unwrap())
                ));
            }
        }
        if !why.is_empty() {
            f.insert("grade".into(), s("M"));
            let msg = f
                .get("msg")
                .and_then(|m| m.as_str())
                .unwrap_or("")
                .to_string();
            f.insert(
                "msg".into(),
                s(&format!(
                    "{msg} ({}이 기준일 {}보다 뒤: 기준일에 시행 중인 문안이 스냅샷에 없다)",
                    why.join(", "),
                    self.date
                )),
            );
        }
        Ok(())
    }

    /// 없는 별표·별지 인용 (`annex_refs` 한 줄)
    pub fn annex_fault(&self, x: &Obj) -> R<Option<Obj>> {
        let to = opt_str(x, "to")?;
        // 하위법령 별표·별지 위임(`to: "대통령령"` 등)은 자기 법령의 별표 누락 결함이 아니다 (#579).
        // 비문자열 `to` 는 위에서 명시 오류로 거부해 거짓 결함으로 둔갑하지 않게 한다 (#766).
        // 건너뛰는 행은 나머지 칸을 요구하지 않는다 — 생산자가 그 칸들을 채운다는 보장이 없다 (#766 리뷰).
        // 단 kind 칸이 명시돼 있으면 그 값은 검증한다. 조기 반환이 kind 검증보다 앞서면
        // {"to": "대통령령", "kind": 999} 같은 손상이 미검증으로 통과한다 (#139 리뷰 NB-2).
        if to.is_some_and(|s| !s.is_empty()) {
            if x.contains_key("kind") {
                check_annex_kind(&get_code(x, "kind")?)?;
            }
            return Ok(None);
        }
        let law = get_str(x, "law")?;
        let _ = get_str(x, "law_name")?;
        let _ = get_code(x, "art")?;
        let _ = get_code(x, "para")?;
        let _ = get_code(x, "item")?;
        let kind = get_code(x, "kind")?;
        check_annex_kind(&kind)?;
        let annex = get_code(x, "annex")?;
        let _ = get_str(x, "quote")?;
        let li = *self
            .byid
            .get(law)
            .ok_or_else(|| format!("KeyError: {law}"))?;
        // annex 는 본번*1000+가지번호 인코딩이라 본번 0(별표 0·별지 제0호서식·가지번호만 있는 값)은
        // 실재할 수 없는 인용이다. 원문에 그런 인용이 있으면 생산자가 그대로 낼 수 있으므로 입력
        // 오류로 전체 검사를 죽이지 않되, 목록에 같은 값이 있어도 해소된 것으로 보지 않고 결함으로
        // 낸다 (#24).
        let main_zero = annex.divmod1000().0 == "0";
        if !main_zero && self.laws[li].have.contains(&(kind.clone(), annex.clone())) {
            return Ok(None);
        }
        let k1 = kind == Code::S(1);
        let (hi, lo) = annex.divmod1000();
        let nm = format!(
            "{}{hi}{}{}",
            if k1 { "별표 " } else { "별지 제" },
            if lo != 0 {
                format!("의{lo}")
            } else {
                String::new()
            },
            if k1 { "" } else { "호서식" }
        );
        // 별표 목록 자체가 원문에 없으면(annex_known=false) 목록에 없다는 단정을 할 수 없다 (#935).
        let unsure = self.laws[li].annex_unsure || !self.laws[li].annex_known;
        let mut f = obj(vec![
            ("grade", s(if unsure { "M" } else { "A" })),
            ("kind", s("danglingAnnex")),
            ("law", get(x, "law")?.clone()),
            ("law_name", get(x, "law_name")?.clone()),
            ("art", get(x, "art")?.clone()),
            ("para", get(x, "para")?.clone()),
            ("item", get(x, "item")?.clone()),
            ("dst", get(x, "law")?.clone()),
            ("dst_art", Value::from(0)),
            ("annex_kind", get(x, "kind")?.clone()),
            ("annex_code", get(x, "annex")?.clone()),
            ("quote", get(x, "quote")?.clone()),
            (
                "msg",
                s(&if unsure {
                    format!("이 법령의 별표 목록에 없는 인용(자치법규 별표 제목에 번호 없음): {nm}")
                } else {
                    format!("이 법령의 별표 목록에 없는 인용: {nm}")
                }),
            ),
        ]);
        if !unsure {
            self.date_adjust(&mut f)?;
        }
        Ok(Some(f))
    }

    /// 이어지지 않는 인용을 결함으로 단정할 수 없는 까닭 (`kdocs.unverifiable`).
    /// 비법령 문서(`doc`)의 종류별 사유에 더해, 생산자가 현행 조로 단정할 수 없다고
    /// 표시한 `doubt` 는 일반 법령 인용에서도 효력이 있다 (#24). 출처 종류만으로
    /// 표시를 버리면 단정할 수 없는 인용이 A등급 결함으로 굳는다.
    fn doc_unverifiable(&self, r: &Obj, di: usize, w: &Want) -> R<Option<String>> {
        let same_law = opt_flag(r, "same_law")?;
        let bare = opt_flag(r, "bare")?;
        let explicit = opt_flag(r, "explicit")?;
        let doubt = opt_str(r, "doubt")?;
        let Some(src_id) = r.get("src").and_then(|v| v.as_str()) else {
            return Ok(None);
        };
        let Some(&si) = self.byid.get(src_id) else {
            return Ok(None);
        };
        let src = &self.laws[si];
        let Some(k) = src.doc.as_deref() else {
            // 일반 법령: 종류별 사유는 없지만 `doubt` 표시 자체는 그대로 인정한다.
            return Ok(doubt.filter(|d| !d.is_empty()).map(str::to_string));
        };
        let dst = &self.laws[di];
        if klaw_xml::kdocs::is_case_kind(k) {
            if src.old_version {
                return Ok(Some("oldVersion".into()));
            }
            if same_law {
                return Ok(Some("sameLaw".into()));
            }
            if src.doc_date.len() != 8 || dst.eff_digits.len() != 8 || src.doc_date < dst.eff_digits
            {
                return Ok(Some("versionUnknown".into()));
            }
        }
        if let Some(d) = doubt {
            if !d.is_empty() {
                return Ok(Some(d.into()));
            }
        }
        // 별표 문서의 조문 번호는 모법령 조문을 가리킨다. 자기 자신으로 해소된 인용은
        // 별표 문서에 그 조가 없다는 뜻이 아니므로 검증 불가다 (#935).
        if klaw_xml::kdocs::is_annex_kind(k) && (bare || dst.id == src.id) {
            return Ok(Some("bareArticle".into()));
        }
        if k == "eflaw_history" && src.old_version {
            return Ok(Some("oldVersion".into()));
        }
        if klaw_xml::kdocs::is_aux_kind(k) {
            return Ok(Some("auxDoc".into()));
        }
        if k == "trty" {
            if dst.id != src.id {
                return Ok(Some("versionUnknown".into()));
            }
            if !explicit {
                return Ok(Some("otherTreaty".into()));
            }
            let mut nums: Vec<i64> = src
                .arts
                .iter()
                .filter(|(_, arr)| arr.iter().any(|a| !a.deleted))
                .filter_map(|(c, _)| c.small().map(|v| v / 1000))
                .filter(|&n| n > 0)
                .collect();
            nums.sort_unstable();
            nums.dedup();
            if nums.iter().enumerate().any(|(i, &n)| n != (i as i64) + 1) {
                return Ok(Some("gappedArticles".into()));
            }
            if w.para.nz() || w.item.nz() || w.mok.nz() {
                return Ok(Some("paraStyle".into()));
            }
        }
        Ok(None)
    }

    /// 중복 조문번호
    pub fn duplicate_faults(&self) -> R<Vec<Obj>> {
        let mut out = Vec::new();
        for l in &self.laws {
            if l.context
                || l.doc.as_deref().is_some_and(|k| {
                    klaw_xml::kdocs::is_annex_kind(k) || klaw_xml::kdocs::is_aux_kind(k)
                })
            {
                continue;
            }
            for (code, arr) in self.idx(&l.id).unwrap() {
                if arr.len() > 1 && code.nz() {
                    let mut f = obj(vec![
                        ("grade", s("A")),
                        ("kind", s("duplicateArticle")),
                        ("law", s(&l.id)),
                        ("law_name", s(&l.name)),
                        ("art", code.to_value()),
                        (
                            "msg",
                            s(&format!("{}가 {}번 나온다", artlabel(code), arr.len())),
                        ),
                    ]);
                    self.date_adjust(&mut f)?;
                    out.push(f);
                }
            }
        }
        Ok(out)
    }

    /// 인용 하나: r 을 파이썬처럼 고치고(status 등) 결함을 낸다.
    pub fn check_ref(&self, r: &mut Obj, want_jun: bool) -> R<RefOut> {
        // `status_note` 는 이 검사가 내는 출력 칸이다. 입력에 있던 낡은 값(예: 이전 실행의
        // `ok_ambig`)이 해소 경로에 따라 그대로 남으면 모호하지 않은 인용이 모호한 것으로,
        // 결함 인용이 정상 해소된 것처럼 읽힌다. 판정 전에 지우고 필요한 경로에서만 다시 쓴다.
        r.remove("status_note");
        let mut out = RefOut {
            fault: None,
            ok: false,
            recv: None,
            jun: None,
        };
        let finish = |r: &mut Obj, mut out: RefOut| -> R<RefOut> {
            // 실재 조·항·호로 해소된 인용(`out.ok`)만 위임 이행 수신으로 인정한다 (#559).
            if out.ok {
                if let Some(Value::String(d)) = r.get("dst") {
                    if !d.is_empty() {
                        out.recv =
                            Some((py_str(get(r, "src")?)?, d.clone(), get_code(r, "dst_art")?));
                    }
                }
            }
            if want_jun {
                out.jun = Some(jun_nodes(r)?);
            }
            Ok(out)
        };
        // `src` 및 출처·대상 단위 칸은 `dst: null`(외부 인용)이거나 해소 성공(`ok`)일 때도 먼저 검증한다 (#766).
        match get(r, "src")? {
            Value::String(_) | Value::Null => {}
            v => return Err(format!("src 가 문자열이 아니다: {v}")),
        }
        let _ = get_str(r, "src_name")?;
        let _ = get_code(r, "src_art")?;
        let _ = get_code(r, "src_para")?;
        let _ = get_code(r, "src_item")?;
        let w = Want {
            para: get_code(r, "dst_para")?,
            item: get_code(r, "dst_item")?,
            mok: opt_code(r, "dst_mok")?.unwrap_or(Code::ZERO),
        };
        let dst_art = get_code(r, "dst_art")?;
        let _ = get_str(r, "quote")?;
        let _ = opt_flag(r, "same_law")?;
        let _ = opt_flag(r, "bare")?;
        let _ = opt_flag(r, "explicit")?;
        // 범위 인용(`제1호부터 제5호까지`)의 중간 단위 표시. 생산자(klaw-resolve)가
        // 끝점 사이를 전개한 레코드에만 붙이며 끝점 자체에는 붙지 않는다.
        let range_mid = opt_flag(r, "range")?;
        let doubt_opt = opt_str(r, "doubt")?.map(str::to_string);
        // 생산자가 남긴 모호 표시(#846). 값을 읽지 않으면 모호한 인용이 확실한 인용과 구분되지 않는다.
        let amb_opt = match r.get("amb") {
            None | Some(Value::Null) => None,
            Some(Value::String(x)) => Some(x.clone()),
            Some(v) => return Err(format!("amb 가 문자열이 아니다: {v}")),
        };
        let alts_opt: Option<Vec<String>> = match r.get("alts") {
            None | Some(Value::Null) => None,
            Some(Value::Array(a)) => {
                let mut out_alts = Vec::with_capacity(a.len());
                for v in a {
                    let Some(s) = v.as_str() else {
                        return Err(format!("alts 원소가 문자열이 아니다: {v}"));
                    };
                    out_alts.push(s.to_string());
                }
                Some(out_alts)
            }
            Some(v) => return Err(format!("alts 가 목록이 아니다: {v}")),
        };
        let dst0 = match get(r, "dst")? {
            Value::Null => {
                r.insert("status".into(), s("external"));
                return finish(r, out);
            }
            Value::String(d) => d.clone(),
            v => return Err(format!("dst 가 문자열이 아니다: {v}")),
        };
        let mut dst = dst0;
        let mut alt_switched = false;
        if let Some(alts) = alts_opt {
            if !alts.is_empty() && !self.ref_resolves(&dst, &w, &dst_art) {
                for nm in &alts {
                    if let Some(&ai) = self.byname.get(&norm(nm)) {
                        let aid = self.laws[ai].id.clone();
                        if self.ref_resolves(&aid, &w, &dst_art) {
                            r.insert("dst".into(), s(&aid));
                            r.insert("dst_name".into(), s(&self.laws[ai].name));
                            r.insert("status_note".into(), s("ok_ambig"));
                            dst = aid;
                            alt_switched = true;
                            break;
                        }
                    }
                }
            }
        }
        let di = *self
            .byid
            .get(&dst)
            .ok_or_else(|| format!("KeyError: {dst}"))?;
        let dname = self.laws[di].name.clone();
        let arts = self.laws[di].arts.get(&dst_art);
        let base: Vec<(&str, Value)> = vec![
            ("law", get(r, "src")?.clone()),
            ("law_name", get(r, "src_name")?.clone()),
            ("art", get(r, "src_art")?.clone()),
            ("para", get(r, "src_para")?.clone()),
            ("item", get(r, "src_item")?.clone()),
            ("dst", s(&dst)),
            ("dst_name", s(&dname)),
            ("dst_art", get(r, "dst_art")?.clone()),
            ("dst_para", get(r, "dst_para")?.clone()),
            ("dst_item", get(r, "dst_item")?.clone()),
            ("quote", get(r, "quote")?.clone()),
        ];
        let fault = |grade: &str, kind: &str, extra: Vec<(&str, Value)>, msg: String| -> Obj {
            let mut v = vec![("grade", s(grade)), ("kind", s(kind))];
            v.extend(base.iter().cloned());
            v.extend(extra);
            v.push(("msg", s(&msg)));
            obj(v)
        };
        let al = artlabel(&dst_art);
        let f = match arts {
            None => Some(fault(
                "A",
                "danglingArticle",
                vec![],
                dangling_article_msg(&dname, &al),
            )),
            Some(arts) if arts.is_empty() => Some(fault(
                "A",
                "danglingArticle",
                vec![],
                dangling_article_msg(&dname, &al),
            )),
            // 조 자체가 삭제된 조문(deleted: true)은 조·항 단위 인용 모두 등급 A deletedArticle 이다.
            // 조문은 살아 있고 항만 전부 삭제된 조문(deleted: false, 모든 Para.deleted)은
            // art_matches 가 항을 짚은 인용에만 항 삭제를 보므로 조 단위 인용(dst_para=0)이 해소된다.
            // 이 경계는 `issue24_deleted_article_and_all_deleted_para_citation_boundary` 로 고정했고,
            // 조 단위 인용을 결함으로 볼지 하는 명세는 미확정이다(#24/INV-10).
            Some(arts) if arts.iter().all(|a| a.deleted) => Some(fault(
                "A",
                "deletedArticle",
                vec![],
                format!("「{dname}」 {al}는 삭제되었다"),
            )),
            Some(arts) if arts.iter().any(|a| art_matches(a, &w)) => None,
            Some(arts) => {
                let (para, item, mok) = (&w.para, &w.item, &w.mok);
                let live: Vec<&Art> = arts.iter().filter(|a| !a.deleted).collect();
                let ps: Vec<&Para> = live
                    .iter()
                    .flat_map(|a| a.paras.iter().filter(|p| para_no_matches(a, p, para)))
                    .collect();
                let ps_live: Vec<&Para> = ps.iter().copied().filter(|p| !p.deleted).collect();
                let at_para = if para.nz() {
                    format!(" 제{para}항")
                } else {
                    String::new()
                };
                if para.nz() && ps.is_empty() {
                    let mx = arts.iter().map(|a| a.paras.len()).max().unwrap();
                    Some(fault(
                        "A",
                        "danglingPara",
                        vec![],
                        dangling_para_msg(&al, para, mx),
                    ))
                } else if para.nz() && ps.iter().all(|p| p.deleted) {
                    Some(fault(
                        "A",
                        "deletedPara",
                        vec![],
                        format!("{al} 제{para}항은 삭제되었다"),
                    ))
                } else if item.nz() {
                    let matched_items: Vec<&Item> = ps_live
                        .iter()
                        .flat_map(|p| p.items.iter())
                        .filter(|i| i.no == *item)
                        .collect();
                    if matched_items.is_empty() {
                        Some(fault(
                            "A",
                            "danglingItem",
                            vec![],
                            format!("{al}{at_para}에는 {}가 없다", itemlabel(item)),
                        ))
                    } else if matched_items.iter().all(|i| i.deleted) {
                        Some(fault(
                            "A",
                            "deletedItem",
                            vec![],
                            format!("{al}{at_para} {}는 삭제되었다", itemlabel(item)),
                        ))
                    } else if mok.nz() {
                        let matched_subs: Vec<&Sub> = matched_items
                            .iter()
                            .filter(|i| !i.deleted)
                            .flat_map(|i| i.subs.iter())
                            .filter(|s| s.no == *mok)
                            .collect();
                        if matched_subs.is_empty() {
                            let g = mok_char(mok)?;
                            Some(fault(
                                "A",
                                "danglingMok",
                                vec![("dst_mok", mok.to_value())],
                                format!("{al}{at_para} {}에는 {g}목이 없다", itemlabel(item)),
                            ))
                        } else if matched_subs.iter().all(|s| s.deleted) {
                            let g = mok_char(mok)?;
                            Some(fault(
                                "A",
                                "deletedMok",
                                vec![("dst_mok", mok.to_value())],
                                format!("{al}{at_para} {} {g}목은 삭제되었다", itemlabel(item)),
                            ))
                        } else {
                            Some(fault("M", "copySplit", vec![], copy_split_msg(&al)))
                        }
                    } else {
                        Some(fault("M", "copySplit", vec![], copy_split_msg(&al)))
                    }
                } else if mok.nz() {
                    let g = mok_char(mok)?;
                    Some(fault(
                        "A",
                        "danglingMok",
                        vec![("dst_mok", mok.to_value())],
                        format!("{al}{at_para}에는 호 없이 {g}목이 없다"),
                    ))
                } else {
                    Some(fault("M", "copySplit", vec![], copy_split_msg(&al)))
                }
            }
        };
        // 범위 인용의 중간 단위가 삭제된 조·항·호·목이면 결함이 아니다 (#24).
        // `제1호부터 제5호까지`는 살아있는 호 전체를 가리키는 표기라, 사이에
        // 삭제 표지(`3. 삭제 <날짜>`)가 남은 호가 있어도 인용 자체는 정상이다.
        // 끝점은 `range` 표시가 없어 종전대로 검사하므로, 끝점이 없거나 삭제된
        // 범위 인용은 끝점 결함으로 그대로 드러난다. 중간 단위가 아예 없는
        // 경우(dangling*)도 번호열 자체가 어긋난 것이라 결함을 유지한다.
        // 삭제 단위를 실체로 해소한 것은 아니므로 `out.ok`(위임 수신 인정)는
        // 세우지 않는다.
        let range_interior_deleted = range_mid
            && f.as_ref().is_some_and(|f| {
                matches!(
                    f.get("kind").and_then(Value::as_str),
                    Some("deletedArticle" | "deletedPara" | "deletedItem" | "deletedMok")
                )
            });
        match f {
            None => {
                r.insert("status".into(), s("ok"));
                // 대안 법령으로 바꾸지 않았더라도 `amb` 표시가 있으면 모호함을 드러낸다 (#846).
                if !alt_switched && amb_opt.as_deref().is_some_and(|x| !x.is_empty()) {
                    r.insert("status_note".into(), s("ok_ambig"));
                }
                out.ok = true;
            }
            Some(_) if range_interior_deleted => {
                r.insert("status".into(), s("ok"));
                r.insert("status_note".into(), s("rangeInteriorDeleted"));
            }
            Some(mut f) => {
                if let Some(why) = self.doc_unverifiable(r, di, &w)? {
                    let has_doubt = doubt_opt.as_deref().is_some_and(|d| !d.is_empty());
                    let reg_signal = (why == "versionUnknown")
                        .then(|| {
                            let sid = r.get("src")?.as_str()?;
                            let &si = self.byid.get(sid)?;
                            let src = &self.laws[si];
                            let dst = &self.laws[di];
                            let k = src.doc.as_deref()?;
                            (klaw_xml::kdocs::is_case_kind(k)
                                && !has_doubt
                                && src.doc_date.len() != 8
                                && src.reg_date.len() == 8
                                && dst.eff_digits.len() == 8
                                && src.reg_date >= dst.eff_digits)
                                .then(|| src.reg_date.clone())
                        })
                        .flatten();
                    if let Some(rd) = reg_signal {
                        f.insert("grade".into(), s("M"));
                        f.insert("doubt".into(), s("regDate"));
                        let msg = f
                            .get("msg")
                            .and_then(|m| m.as_str())
                            .unwrap_or("")
                            .to_string();
                        f.insert(
                            "msg".into(),
                            s(&format!(
                                "{msg} (회신일 미상·등록일시 {rd} 기준 기계적 신호)"
                            )),
                        );
                        r.insert("status".into(), s("fault"));
                        r.insert("status_note".into(), s("regDate"));
                        out.fault = Some(f);
                    } else {
                        r.insert("status".into(), s("unverifiable"));
                        r.insert("status_note".into(), s(&why));
                    }
                } else {
                    r.insert("status".into(), s("fault"));
                    self.date_adjust(&mut f)?;
                    out.fault = Some(f);
                }
            }
        }
        finish(r, out)
    }

    /// 위임 검사 결과 (#846). 시행령 부재(문맥 전용 포함)와 수신 완료를 구분한다.
    pub fn deleg_check(
        &self,
        d: &Obj,
        received: impl Fn(&str, &str, &Code) -> bool,
    ) -> R<DelegOutcome> {
        let to = get_str(d, "to")?;
        // 대통령령 위임이 아닌 행은 건너뛰므로 나머지 칸을 요구하지 않는다 (#766 리뷰).
        if to != "대통령령" {
            return Ok(DelegOutcome::NonDecree);
        }
        let law = get_str(d, "law")?;
        let law_name = get_str(d, "law_name")?;
        let art = get_code(d, "art")?;
        let _ = get_code(d, "para")?;
        let _ = get_str(d, "quote")?;
        let key = norm(law_name) + "시행령";
        let Some(&di) = self.byname.get(&key) else {
            return Ok(DelegOutcome::NoChildLaw);
        };
        let dec = &self.laws[di];
        if dec.context {
            return Ok(DelegOutcome::ChildContext);
        }
        if received(&dec.id, law, &art) {
            return Ok(DelegOutcome::Received);
        }
        let al = artlabel(&art);
        Ok(DelegOutcome::Unreceived(obj(vec![
            ("grade", s("M")),
            ("kind", s("delegationUnreceived")),
            ("law", get(d, "law")?.clone()),
            ("law_name", get(d, "law_name")?.clone()),
            ("art", get(d, "art")?.clone()),
            ("para", get(d, "para")?.clone()),
            ("quote", get(d, "quote")?.clone()),
            (
                "msg",
                s(&format!(
                    "{al}의 대통령령 위임을 「{}」이 '법 {al}'로 인용하지 않는다",
                    dec.name
                )),
            ),
        ])))
    }

    /// 위임 미이행 후보 (deleg 한 줄)
    pub fn deleg_fault(
        &self,
        d: &Obj,
        received: impl Fn(&str, &str, &Code) -> bool,
    ) -> R<Option<Obj>> {
        match self.deleg_check(d, received)? {
            DelegOutcome::Unreceived(f) => Ok(Some(f)),
            _ => Ok(None),
        }
    }

    /// 부칙: 없는 조의 개정규정(A), 같은 조에 시행일 둘 이상(M)
    ///
    /// 부칙 머리에 다른 법령명이 붙은 타법개정 부칙이면 개정규정 인용은 그 개정
    /// 법령의 본문 조문이다(#24). 그 법령이 입력에 있으면 그 본문과 대조하고,
    /// 없으면 자기 본문을 근거로 없는 조라고 하지 않는다.
    pub fn addendum_faults(&self) -> Vec<Obj> {
        let mut out = Vec::new();
        for l in &self.laws {
            let Some(ad) = &l.add else { continue };
            let own_idx = self.idx(&l.id).unwrap();
            let other_owner = ad.owner.as_deref().filter(|nm| norm(nm) != norm(&l.name));
            let owner = other_owner.and_then(|nm| {
                self.byname
                    .get(&norm(nm))
                    .map(|&i| &self.laws[i])
                    .filter(|o| !o.context)
            });
            for (code, qi) in &ad.refs {
                let (idx, dst_id, owner_name) = match (other_owner, owner) {
                    (Some(_), Some(o)) => (&o.arts, o.id.as_str(), Some(o.name.as_str())),
                    (Some(_), None) => continue,
                    (None, _) => (own_idx, l.id.as_str(), None),
                };
                if !idx.contains_key(code) {
                    let mut f = obj(vec![
                        ("grade", s("A")),
                        ("kind", s("addendumDangling")),
                        ("law", s(&l.id)),
                        ("law_name", s(&l.name)),
                        ("art", Value::from(0)),
                        ("dst", s(dst_id)),
                        ("dst_art", code.to_value()),
                        ("quote", s(&ad.quotes[*qi as usize])),
                    ]);
                    let msg = match owner_name {
                        Some(nm) => {
                            f.insert("dst_name".into(), s(nm));
                            format!(
                                "최근 부칙({})이 가리키는 「{nm}」 {}의 개정규정이 본문에 없다",
                                ad.date_str,
                                artlabel(code)
                            )
                        }
                        None => format!(
                            "최근 부칙({})이 가리키는 {}의 개정규정이 본문에 없다",
                            ad.date_str,
                            artlabel(code)
                        ),
                    };
                    f.insert("msg".into(), s(&msg));
                    out.push(f);
                }
            }
            for ((code, pn, itn, mkn), ds) in &ad.dates {
                if ds.len() > 1 {
                    let mut pl = String::new();
                    if !pn.is_empty() {
                        pl.push_str(&format!("제{pn}항"));
                    }
                    if !itn.is_empty() {
                        pl.push_str(&format!("제{itn}호"));
                    }
                    if !mkn.is_empty() {
                        pl.push_str(&format!("{mkn}목"));
                    }
                    out.push(obj(vec![
                        ("grade", s("M")),
                        ("kind", s("addendumDateClash")),
                        ("law", s(&l.id)),
                        ("law_name", s(&l.name)),
                        ("art", code.to_value()),
                        (
                            "msg",
                            s(&format!(
                                "최근 부칙이 {}{pl}의 개정규정에 시행일을 둘 이상 준다: {}",
                                artlabel(code),
                                py_repr_list(ds.iter())
                            )),
                        ),
                    ]));
                }
            }
        }
        out
    }

    fn name_or(&self, law: &Option<String>, default: &str) -> String {
        law.as_ref()
            .and_then(|id| self.byid.get(id))
            .map(|&i| self.laws[i].name.clone())
            .unwrap_or_else(|| default.to_string())
    }

    /// 준용 순환. 간선은 준용 목록 차례대로 준다.
    ///
    /// 파이썬은 간선 집합을 `set` 으로 들고 있어, 순환을 내는 차례와 순환 안의 꼭짓점 차례가
    /// 문자열 해시(PYTHONHASHSEED)에 따라 실행마다 바뀐다. 여기서는 집합을 넣은 차례로 돈다(결정적).
    /// 어떤 꼭짓점 모임이 순환인지는 차례와 상관없이 같다.
    pub fn junyong_faults(&self, edges: &[(Node, Node)]) -> Vec<Obj> {
        // klaw-sem 전파의 순환 판정과 같은 단위·같은 간선 집합을 쓴다 (#846):
        // 꼭짓점은 (법, 조, 항, 호) 이고, 자기 자신으로 돌아오는 간선도 결함으로 남긴다.
        let mut g: IndexMap<Node, IndexSet<Node>> = IndexMap::new();
        for (a, b) in edges {
            g.entry(a.clone()).or_default().insert(b.clone());
        }
        let mut out = Vec::new();
        let mut scc_list = sccs(&g);
        scc_list.sort_by(|a, b| a.iter().min().cmp(&b.iter().min()));
        for scc in scc_list {
            if scc.len() > 1 || g.get(&scc[0]).is_some_and(|vs| vs.contains(&scc[0])) {
                // 대표 노드를 최소 튜플로 고르고, SCC 안의 실제 간선만 따라 출발점으로 돌아오는 고리를 출력한다 (#206, #912).
                // 예전에는 DFS 방문 순서를 화살표로 이어, 사이에 간선이 없는 짝까지 경로처럼 보였다.
                let rep = scc.iter().min().unwrap().clone();
                let scc_set: HashSet<&Node> = scc.iter().collect();
                let order = cycle_order(&rep, &scc_set, &g);
                let parts: Vec<String> = order
                    .iter()
                    .map(|x| {
                        let pl = artlabel(&x.1)
                            + &(if x.2.nz() {
                                format!("제{}항", x.2)
                            } else {
                                String::new()
                            })
                            + &(if x.3.nz() {
                                itemlabel(&x.3)
                            } else {
                                String::new()
                            });
                        format!("{} {pl}", self.name_or(&x.0, "?"))
                    })
                    .collect();
                out.push(obj(vec![
                    ("grade", s("M")),
                    ("kind", s("junyongCycle")),
                    ("law", rep.0.as_ref().map_or(Value::Null, |x| s(x))),
                    ("art", rep.1.to_value()),
                    ("item", rep.3.to_value()),
                    ("law_name", s(&self.name_or(&rep.0, ""))),
                    ("msg", s(&format!("준용 순환: {}", parts.join(" → ")))),
                ]));
            }
        }
        out
    }
}

/// SCC 안에서 `rep` 에서 출발해 실제 간선만 따라 `rep` 으로 돌아오는 결정적 고리를 돌려준다.
/// 마지막 노드는 출발점 `rep` 의 반복이다(제 고리면 `[rep, rep]`). BFS 로 최단 고리를 찾고
/// 인접 노드는 정렬해 순서를 고정한다 (#912).
fn cycle_order(
    rep: &Node,
    scc_set: &HashSet<&Node>,
    g: &IndexMap<Node, IndexSet<Node>>,
) -> Vec<Node> {
    if g.get(rep).is_some_and(|vs| vs.contains(rep)) {
        return vec![rep.clone(), rep.clone()];
    }
    let sorted_in = |u: &Node| -> Vec<Node> {
        let mut v: Vec<Node> = g
            .get(u)
            .map(|vs| {
                vs.iter()
                    .filter(|x| scc_set.contains(*x))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    };
    let mut parent: HashMap<Node, Node> = HashMap::new();
    let mut visited: HashSet<Node> = HashSet::new();
    let mut q: std::collections::VecDeque<Node> = std::collections::VecDeque::new();
    visited.insert(rep.clone());
    let mut closing: Option<Node> = None;
    for v in sorted_in(rep) {
        if v == *rep {
            closing = Some(rep.clone());
            break;
        }
        if visited.insert(v.clone()) {
            parent.insert(v.clone(), rep.clone());
            q.push_back(v);
        }
    }
    while closing.is_none() {
        let Some(u) = q.pop_front() else { break };
        for v in sorted_in(&u) {
            if v == *rep {
                closing = Some(u.clone());
                break;
            }
            if visited.insert(v.clone()) {
                parent.insert(v.clone(), u.clone());
                q.push_back(v);
            }
        }
    }
    let Some(end) = closing else {
        return vec![rep.clone()];
    };
    let mut chain: Vec<Node> = Vec::new();
    let mut cur = end;
    for _ in 0..=scc_set.len() {
        chain.push(cur.clone());
        if cur == *rep {
            break;
        }
        match parent.get(&cur) {
            Some(p) => cur = p.clone(),
            None => break,
        }
    }
    chain.reverse();
    if chain.first() != Some(rep) {
        chain.insert(0, rep.clone());
    }
    chain.push(rep.clone());
    chain
}

/// `analysis.sccs(g)`: 반복형 Tarjan. 역위상 순서(싱크 쪽 먼저).
pub fn sccs<N: Clone + Eq + std::hash::Hash>(g: &IndexMap<N, IndexSet<N>>) -> Vec<Vec<N>> {
    let mut ids: IndexSet<N> = IndexSet::new();
    for (k, _) in g {
        ids.insert(k.clone());
    }
    for (_, vs) in g {
        for w in vs {
            ids.insert(w.clone());
        }
    }
    let n = ids.len();
    let adj: Vec<Vec<usize>> = (0..n)
        .map(|i| {
            g.get(&ids[i]).map_or(vec![], |vs| {
                vs.iter().map(|w| ids.get_index_of(w).unwrap()).collect()
            })
        })
        .collect();
    const UNSET: usize = usize::MAX;
    let (mut index, mut low, mut on) = (vec![UNSET; n], vec![0usize; n], vec![false; n]);
    let (mut st, mut out, mut cnt): (Vec<usize>, Vec<Vec<N>>, usize) = (vec![], vec![], 0);
    for root in 0..n {
        if index[root] != UNSET {
            continue;
        }
        let mut work: Vec<(usize, usize)> = vec![(root, 0)];
        index[root] = cnt;
        low[root] = cnt;
        cnt += 1;
        st.push(root);
        on[root] = true;
        while let Some(&mut (v, ref mut pos)) = work.last_mut() {
            let mut pushed = None;
            while *pos < adj[v].len() {
                let w = adj[v][*pos];
                *pos += 1;
                if index[w] == UNSET {
                    index[w] = cnt;
                    low[w] = cnt;
                    cnt += 1;
                    st.push(w);
                    on[w] = true;
                    pushed = Some(w);
                    break;
                }
                if on[w] {
                    low[v] = low[v].min(index[w]);
                }
            }
            if let Some(w) = pushed {
                work.push((w, 0));
                continue;
            }
            work.pop();
            if let Some(&(u, _)) = work.last() {
                low[u] = low[u].min(low[v]);
            }
            if low[v] == index[v] {
                let mut comp = vec![];
                loop {
                    let w = st.pop().unwrap();
                    on[w] = false;
                    comp.push(ids[w].clone());
                    if w == v {
                        break;
                    }
                }
                out.push(comp);
            }
        }
    }
    out
}

// ------------------------------------------------------------ 헌재결정례 대조

/// `ymd(s)`: 'YYYYMMDD' 또는 'YYYY. M. D.' → 'YYYYMMDD', 아니면 ''.
///
/// 달력에 없는 날짜(`20261340`·`2026. 13. 40.`)와 사건번호 같은 8자리 숫자는
/// 날짜로 쓰지 않는다. 무효 후보를 문자열 비교에 넣으면 종국일자 뒤 개정
/// 여부가 거꾸로 판정되므로, 후보를 자리 순서대로 보아 처음 만나는 유효한
/// 달력 날짜만 돌려준다. 전각 등 유니코드 십진 숫자는 ASCII 로 정규화한다 (#24).
pub fn ymd(s: &str) -> String {
    let mut cands: Vec<(usize, (i64, i64, i64))> = Vec::new();
    // (?<!\d)(\d{8})(?!\d): 10진 글자 연속이 정확히 8자인 자리
    let cs: Vec<(usize, char)> = s.char_indices().collect();
    let mut i = 0;
    while i < cs.len() {
        if is_decimal(cs[i].1) {
            let mut j = i;
            while j < cs.len() && is_decimal(cs[j].1) {
                j += 1;
            }
            if j - i == 8 {
                let d: Vec<i64> = cs[i..j]
                    .iter()
                    .map(|(_, c)| decimal_value(*c).expect("decimal") as i64)
                    .collect();
                cands.push((
                    cs[i].0,
                    (
                        d[0] * 1000 + d[1] * 100 + d[2] * 10 + d[3],
                        d[4] * 10 + d[5],
                        d[6] * 10 + d[7],
                    ),
                ));
            }
            i = j;
        } else {
            i += 1;
        }
    }
    cands.extend(dotted_ymd_cands(s));
    cands.sort_by_key(|(pos, _)| *pos);
    for (_, (y, m, d)) in cands {
        if p_valid((y, m, d)) {
            return format!("{y:04}{m:02}{d:02}");
        }
    }
    String::new()
}

/// 점표기 날짜(`YYYY. M. D.`) 후보를 자리 순서대로 모은다. 양끝이 십진 숫자인
/// 조각은 버린다 — 다섯 자리 이상 숫자의 뒷부분을 연도로, 세 자리 이상 숫자의
/// 앞부분을 일로 읽지 않는다 (`12026. 1. 1.`·`2026. 1. 123`). 전각 등 유니코드
/// 십진 숫자는 `ymd_rx` 의 십진 글자 클래스로 읽고 `small_int` 가 ASCII 로 굳힌다.
fn dotted_ymd_cands(s: &str) -> Vec<(usize, (i64, i64, i64))> {
    let mut out = Vec::new();
    let mut offset = 0;
    while let Some(d) = ymd_rx().captures(&s[offset..]) {
        let m = d.get(0).unwrap();
        let abs_start = offset + m.start();
        let abs_end = offset + m.end();
        if s[abs_end..].chars().next().is_some_and(is_decimal) {
            // `2020. 5. 2024. 6. 1.` 처럼 일자가 빠진 불완전 접두사 뒤 연도의 앞 두 자리를
            // 일자로 삼킨 경우, 3번째 그룹 시작부터 다시 훑어 뒤따르는 유효 날짜를 보존한다 (#24).
            offset += d.get(3).unwrap().start();
            continue;
        }
        if s[..abs_start].chars().next_back().is_some_and(is_decimal) {
            offset = abs_end;
            continue;
        }
        out.push((
            abs_start,
            (small_int(&d[1]), small_int(&d[2]), small_int(&d[3])),
        ));
        offset = abs_end;
    }
    out
}

/// `sorted(glob.glob(os.path.join(d, "**", "*.xml"), recursive=True))` — 숨은 파일·폴더(점으로 시작)는 glob 처럼 건너뛴다.
/// `glob.glob(os.path.join(d, "**", "*.xml"), recursive=True)` 와 같은 파일 목록.
///
/// #766: 없는 디렉터리·읽지 못한 하위 디렉터리를 침묵으로 건너뛰지 않고 오류로 돌려준다.
/// 심볼릭 링크 디렉터리는 따라가지 않고(순환·중복 방지), 깊이 상한을 둔다.
/// 이름이 `.` 으로 시작하는 파일과 `.xml` 이 아닌 확장자(`.XML`)는 건너뛰되 목록으로 돌려준다.
#[derive(Debug, Default)]
pub struct Globbed {
    pub files: Vec<String>,
    /// 건너뛴 항목 (`숨김 파일`, `대문자 확장자`, `심볼릭 링크 디렉터리` 등)
    pub skipped: Vec<String>,
}

pub fn glob_xml(d: &str) -> R<Globbed> {
    const MAX_DEPTH: usize = 64;
    fn walk(dir: &std::path::Path, depth: usize, out: &mut Globbed) -> R<()> {
        if depth > MAX_DEPTH {
            return Err(format!(
                "detc 디렉터리가 너무 깊다(깊이 {MAX_DEPTH} 초과): {}",
                dir.display()
            ));
        }
        let rd = std::fs::read_dir(dir)
            .map_err(|e| format!("detc 디렉터리를 읽지 못했다: {}: {e}", dir.display()))?;
        for e in rd {
            let e =
                e.map_err(|e| format!("detc 디렉터리를 읽지 못했다: {}: {e}", dir.display()))?;
            let name = e.file_name();
            let name = name.to_string_lossy().into_owned();
            let p = e.path();
            let ft = e
                .file_type()
                .map_err(|e| format!("detc 항목을 살피지 못했다: {}: {e}", p.display()))?;
            if ft.is_symlink() && p.is_dir() {
                out.skipped.push(format!(
                    "심볼릭 링크 디렉터리(따라가지 않음): {}",
                    p.display()
                ));
                continue;
            }
            if name.starts_with('.') {
                out.skipped.push(format!("숨김 항목: {}", p.display()));
                continue;
            }
            if ft.is_dir() {
                walk(&p, depth + 1, out)?;
                continue;
            }
            if name.ends_with(".xml") {
                // FIFO·소켓·장치 파일을 읽으면 무기한 멈출 수 있다: 일반 파일만 읽는다
                // (일반 파일을 가리키는 심볼릭 링크는 따라가고, 깨진 심볼릭 링크는 detc_file 이 읽지 못한 파일로 세게 넘긴다).
                if ft.is_file() {
                    out.files.push(p.to_string_lossy().into_owned());
                } else if ft.is_symlink() {
                    match std::fs::metadata(&p) {
                        Ok(m) if m.is_file() => out.files.push(p.to_string_lossy().into_owned()),
                        Ok(_) => out
                            .skipped
                            .push(format!("일반 파일이 아님: {}", p.display())),
                        Err(_) => out.files.push(p.to_string_lossy().into_owned()),
                    }
                } else {
                    out.skipped
                        .push(format!("일반 파일이 아님: {}", p.display()));
                }
            } else if name.to_ascii_lowercase().ends_with(".xml") {
                out.skipped
                    .push(format!("대문자 확장자(.xml 이 아님): {}", p.display()));
            } else {
                // .txt 같은 다른 확장자도 건너뛴 목록에 세어, 빈 디렉터리와
                // 확장자가 다른 파일만 있는 디렉터리를 구분한다 (#24).
                out.skipped
                    .push(format!("xml 파일이 아님: {}", p.display()));
            }
        }
        Ok(())
    }
    let root = if d.is_empty() { "." } else { d };
    let meta = std::fs::metadata(root).map_err(|e| format!("detc 디렉터리가 없다: {root}: {e}"))?;
    if !meta.is_dir() {
        return Err(format!("detc 경로가 디렉터리가 아니다: {root}"));
    }
    let mut out = Globbed::default();
    walk(std::path::Path::new(root), 0, &mut out)?;
    out.files.sort();
    out.skipped.sort();
    Ok(out)
}

pub(crate) fn basename(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

struct DetcTarget {
    law_idx: usize,
    code: Code,
    old: bool,
    para: i64,
    item: Code,
    partial: bool,
    phrases: Vec<String>,
    unit: String,
    deadline: String,
    interim: &'static str,
}

pub(crate) fn char_bytes(s: &str) -> Vec<usize> {
    let mut b: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
    b.push(s.len());
    b
}

pub(crate) fn ci_of(bmap: &[usize], byte_pos: usize) -> usize {
    bmap.binary_search(&byte_pos).unwrap()
}

pub(crate) fn detc_mask(t: &str, tb: &[usize]) -> (String, Vec<usize>) {
    let mut out: Vec<char> = t.chars().collect();
    for rx in detc_mask_rxs() {
        for m in rx.find_iter(t) {
            let c0 = ci_of(tb, m.start());
            let c1 = ci_of(tb, m.end());
            for ch in &mut out[c0..c1] {
                *ch = ' ';
            }
        }
    }
    // 괄호는 겹친 것까지 한 번에 가린다. 안쪽만 가리면
    // `(2020. 1. 1. 법률 제17000호(특별개정법)로 개정된 것)` 같은 개정연혁에서 바깥 `)` 가 남아
    // `」` 로 끝나는 법령명을 못 찾는다 (#600). 가린 자리는 같은 수의 공백으로 바꾸므로 문자 인덱스는 그대로다.
    let cur: String = out.iter().collect();
    for (a, b) in balanced_paren_spans(&cur) {
        for ch in &mut out[a..b] {
            *ch = ' ';
        }
    }
    let ms: String = out.into_iter().collect();
    let mb = char_bytes(&ms);
    (ms, mb)
}

/// 짝이 맞는 괄호 구간을 문자 인덱스로 돌려준다(겹친 괄호 포함).
///
/// 안쪽 짝도 모두 돌려주므로 바깥 괄호가 닫히지 않은 원문(`(가(나)`)에서도 안쪽 짝은 가려진다
/// (예전 `\\([^()]*\\)` 마스킹과 같은 자리를 가리면서 겹친 괄호까지 덮는다).
fn balanced_paren_spans(s: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    for (i, c) in s.chars().enumerate() {
        match c {
            '(' => stack.push(i),
            ')' => {
                if let Some(o) = stack.pop() {
                    spans.push((o, i + 1));
                }
            }
            _ => {}
        }
    }
    spans
}

fn detc_jumun_str(fields: &HashMap<&str, String>) -> String {
    let fget = |k: &str| fields.get(k).map(|s| s.as_str()).unwrap_or("");
    let j = fget("주문");
    if !strip(j).is_empty() {
        return j.to_string();
    }
    if let Ok(Some(c)) = detc_jumun_rx().captures(fget("전문")) {
        if let Some(m) = c.get(1) {
            return strip(m.as_str()).to_string();
        }
    }
    String::new()
}

fn detc_split_sents(jumun: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut last = 0usize;
    let mut pos = 0usize;
    while pos <= jumun.len() {
        match detc_sent_rx().find_from_pos(jumun, pos) {
            Ok(Some(m)) => {
                out.push(&jumun[last..m.start()]);
                last = m.end();
                pos = if m.end() > pos {
                    m.end()
                } else if pos < jumun.len() {
                    pos + jumun[pos..].chars().next().unwrap().len_utf8()
                } else {
                    break;
                };
            }
            _ => break,
        }
    }
    out.push(&jumun[last..]);
    out
}

/// 한 문장 안에 판정 술어가 여럿이면 술어 끝에서 절을 나눈다 (#24).
/// 나누지 않으면 문장 전체 판정을 목록 순서로 골라, 합헌 절 뒤 위헌 대상이
/// 사라지거나 합헌 대상이 위헌 결함으로 샌다. 한정위헌·한정합헌처럼 긴
/// 술어가 짧은 술어를 품으면 긴 쪽 하나만 남긴다.
fn detc_clause_split(sent: &str) -> Vec<&str> {
    let mut hits: Vec<(usize, usize, usize)> = Vec::new();
    for (order, (_, rx)) in detc_rulings().iter().enumerate() {
        for m in rx.find_iter(sent).flatten() {
            hits.push((m.start(), m.end(), order));
        }
    }
    if hits.len() < 2 {
        return vec![sent];
    }
    hits.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    let mut ends: Vec<usize> = Vec::new();
    let mut covered_until = 0usize;
    for (start, end, _) in hits {
        if start < covered_until {
            continue;
        }
        covered_until = end;
        ends.push(end);
    }
    if ends.len() < 2 {
        return vec![sent];
    }
    let mut out = Vec::new();
    let mut last = 0usize;
    for end in &ends[..ends.len() - 1] {
        out.push(&sent[last..*end]);
        last = *end;
    }
    out.push(&sent[last..]);
    out
}

/// 헌재결정례(`detc_file`) 1건이 전역 `Checker` 에서 조회한 비국소 증인 (`#388` Part 3).
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DetcWitness {
    /// `norm_name -> Option<(law_id, law_name, base_date)>`
    pub byname_probes: Vec<(String, Option<(String, String, String)>)>,
    /// `(law_id, code, Option<Vec<Art>>)`
    pub art_probes: Vec<(String, Code, Option<Vec<Art>>)>,
}

impl DetcWitness {
    pub fn is_valid(&self, ck: &Checker) -> bool {
        for (nm, exp) in &self.byname_probes {
            let cur = ck.byname.get(nm).and_then(|&li| {
                let l = &ck.laws[li];
                if ck.byid.get(&l.id) != Some(&li) {
                    return None;
                }
                Some((l.id.clone(), l.name.clone(), l.base_date.clone()))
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
        true
    }
}

#[derive(Default)]
struct DetcWitnessAcc {
    byname_probes: BTreeMap<String, Option<(String, String, String)>>,
    art_probes: BTreeMap<(String, Code), Option<Vec<Art>>>,
    ambiguous_dup_id: bool,
}

impl DetcWitnessAcc {
    fn probe_byname(&mut self, ck: &Checker, nm: &str) -> Option<usize> {
        let res = ck.byname.get(nm).copied();
        if !self.byname_probes.contains_key(nm) {
            let val = res.map(|li| {
                let l = &ck.laws[li];
                if ck.byid.get(&l.id) != Some(&li) {
                    self.ambiguous_dup_id = true;
                }
                (l.id.clone(), l.name.clone(), l.base_date.clone())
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

    fn finish(self) -> Option<DetcWitness> {
        if self.ambiguous_dup_id {
            return None;
        }
        Some(DetcWitness {
            byname_probes: self.byname_probes.into_iter().collect(),
            art_probes: self
                .art_probes
                .into_iter()
                .map(|((lid, c), a)| (lid, c, a))
                .collect(),
        })
    }
}

fn detc_law_before(
    ck: &Checker,
    ms: &str,
    mb: &[usize],
    pos_c: usize,
    mut acc: Option<&mut DetcWitnessAcc>,
) -> (Option<usize>, bool, usize) {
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
                let gu = detc_gu_rx().is_match(&head[..i]).unwrap_or(false);
                return (Some(li), gu, name_end_c);
            }
        }
        return (None, false, pos_c);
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
        let nm = norm(&head[st..]);
        if let Some(rest) = nm.strip_prefix('구') {
            if lookup(&nm).is_none() {
                if let Some(li) = lookup(rest) {
                    return (Some(li), true, name_end_c);
                }
            }
        }
        if let Some(li) = lookup(&nm) {
            let gu = detc_gu_rx().is_match(&head[..st]).unwrap_or(false);
            return (Some(li), gu, name_end_c);
        }
    }
    (None, false, pos_c)
}

pub(crate) fn detc_phrases(
    sent: &str,
    sb: &[usize],
    ms: &str,
    mb: &[usize],
    start_c: usize,
    end_c: usize,
) -> Vec<String> {
    let stop_c = detc_art_rx()
        .find(&ms[mb[start_c]..mb[end_c]])
        .map(|m| ci_of(mb, mb[start_c] + m.start()))
        .unwrap_or(end_c);
    let mut out = Vec::new();
    let seg = &sent[sb[start_c]..sb[end_c]];
    for c in detc_phrase_rx().captures_iter(seg) {
        let m0 = c.get(0).unwrap();
        let mc = ci_of(sb, sb[start_c] + m0.start());
        if mc < stop_c {
            let p = &c[1];
            if !p.contains('…') && !p.contains("...") {
                out.push(p.to_string());
            }
        }
    }
    out
}

pub(crate) fn detc_same_law_before(s: &str) -> bool {
    let t = s.trim_end();
    [
        "같은 법",
        "같은법",
        "같은 법률",
        "같은법률",
        "동법",
        "동 법률",
        "동법률",
        "위 법",
        "위법",
        "위 법률",
        "위법률",
        "이 법",
        "이법",
        "이 법률",
        "이법률",
    ]
    .iter()
    .any(|suf| t.ends_with(suf))
}

fn is_detc_mok_after_ok(rest: &str) -> bool {
    if !rest
        .chars()
        .next()
        .is_some_and(|c| ('가'..='힣').contains(&c))
    {
        return true;
    }
    const PARTICLES: &[&str] = &[
        "까지의",
        "까지는",
        "까지를",
        "까지에",
        "까지",
        "에서는",
        "에서",
        "부터",
        "내지",
        "으로",
        "이나",
        "또는",
        "과의",
        "와의",
        "및",
        "의",
        "에",
        "을",
        "를",
        "은",
        "는",
        "이",
        "가",
        "과",
        "와",
        "도",
        "만",
        "로",
        "중",
    ];
    for p in PARTICLES {
        if let Some(after) = rest.strip_prefix(p) {
            if !after
                .chars()
                .next()
                .is_some_and(|c| ('가'..='힣').contains(&c))
            {
                return true;
            }
        }
    }
    false
}

pub(crate) fn detc_take_mok(s: &str) -> Option<usize> {
    let trimmed = s.trim_start();
    let ws = s.len() - trimmed.len();
    let mut ch = trimmed.chars();
    let first = ch.next()?;
    let mut buf = [0u8; 4];
    let first_s: &str = first.encode_utf8(&mut buf);
    if !GANADA.contains(&first_s) || ch.next() != Some('목') {
        return None;
    }
    let end = ws + first.len_utf8() + '목'.len_utf8();
    if !is_detc_mok_after_ok(&s[end..]) {
        return None;
    }
    Some(end)
}

fn mid_detc_items(lo: &Code, hi: &Code) -> Vec<Code> {
    let (Code::S(l), Code::S(h)) = (lo, hi) else {
        return Vec::new();
    };
    if *l <= 0 || *h <= *l {
        return Vec::new();
    }
    if l % 1000 == 0 && h % 1000 == 0 && (h - l) / 1000 <= 200 {
        return ((l / 1000 + 1)..(h / 1000))
            .map(|n| Code::S(n * 1000))
            .collect();
    }
    if l / 1000 == h / 1000 && h - l <= 100 {
        let start = if l % 1000 == 0 { l + 2 } else { l + 1 };
        if start < *h {
            return (start..*h).map(Code::S).collect();
        }
    }
    Vec::new()
}

pub(crate) fn parse_detc_subunits(
    seg_ms: &str,
    init_para: i64,
    init_item: &Code,
    require_subunit: bool,
) -> R<Vec<(i64, Code, bool)>> {
    let Some(sub) = detc_rel_head_rx().captures(seg_ms) else {
        return Ok(if require_subunit {
            vec![]
        } else {
            vec![(0, Code::S(0), false)]
        });
    };
    let g_p = sub.get(1);
    let g_i = sub.get(2);
    let g_ib = sub.get(3);
    let mut pos = sub.get(0).unwrap().end();
    let mok_end = detc_take_mok(&seg_ms[pos..]);
    if g_p.is_none() && g_i.is_none() && mok_end.is_none() {
        return Ok(if require_subunit {
            vec![]
        } else {
            vec![(0, Code::S(0), false)]
        });
    }
    let (mut cur_para, mut cur_item) = if let Some(pm) = g_p {
        let p = small_int(pm.as_str());
        let it = if let Some(im) = g_i {
            artnum(im.as_str(), g_ib.map_or("", |x| x.as_str()))?
        } else {
            Code::S(0)
        };
        (p, it)
    } else if let Some(im) = g_i {
        (
            init_para,
            artnum(im.as_str(), g_ib.map_or("", |x| x.as_str()))?,
        )
    } else if *init_item != Code::S(0) {
        (init_para, init_item.clone())
    } else {
        return Ok(if require_subunit {
            vec![]
        } else {
            vec![(0, Code::S(0), false)]
        });
    };
    let mut cur_mok = false;
    if let Some(me) = mok_end {
        pos += me;
        cur_mok = true;
    }
    let mut out = vec![(cur_para, cur_item.clone(), cur_mok)];
    while pos < seg_ms.len() {
        let Some(sc) = detc_rel_step_rx().captures(&seg_ms[pos..]) else {
            break;
        };
        let sm0 = sc.get(0).unwrap();
        let sep = sc.name("sep").unwrap().as_str();
        let mut step_end = sm0.end();
        let (next_para, next_item, next_mok) = if let Some(pm) = sc.name("p") {
            let p = small_int(pm.as_str());
            let it = if let Some(im) = sc.name("pi") {
                artnum(im.as_str(), sc.name("pib").map_or("", |x| x.as_str()))?
            } else {
                Code::S(0)
            };
            let mut mk = false;
            if let Some(me) = detc_take_mok(&seg_ms[pos + step_end..]) {
                step_end += me;
                mk = true;
            }
            (p, it, mk)
        } else if let Some(im) = sc.name("i") {
            let it = artnum(im.as_str(), sc.name("ib").map_or("", |x| x.as_str()))?;
            let mut mk = false;
            if let Some(me) = detc_take_mok(&seg_ms[pos + step_end..]) {
                step_end += me;
                mk = true;
            }
            (cur_para, it, mk)
        } else if sc.name("monly").is_some() {
            if cur_item == Code::S(0) || !is_detc_mok_after_ok(&seg_ms[pos + step_end..]) {
                break;
            }
            (cur_para, cur_item.clone(), true)
        } else {
            break;
        };
        if sep == "에서" && !seg_ms[pos + step_end..].trim_start().starts_with("까지") {
            break;
        }
        let is_rng = matches!(
            sep,
            "부터" | "에서" | "내지" | "~" | "∼" | "～" | "–" | "—" | "-"
        );
        if is_rng && !cur_mok && !next_mok {
            if cur_item == Code::S(0)
                && next_item == Code::S(0)
                && cur_para > 0
                && next_para > cur_para
                && next_para - cur_para <= 200
            {
                for mp in (cur_para + 1)..next_para {
                    out.push((mp, Code::S(0), false));
                }
            } else if cur_para == next_para {
                for mi in mid_detc_items(&cur_item, &next_item) {
                    out.push((cur_para, mi, false));
                }
            }
        }
        let cand = (next_para, next_item.clone(), next_mok);
        if out.last() != Some(&cand) {
            out.push(cand);
        }
        cur_para = next_para;
        cur_item = next_item;
        cur_mok = next_mok;
        pos += step_end;
    }
    Ok(out)
}

pub(crate) fn detc_elem_text(el: roxmltree::Node) -> String {
    let mut out = String::new();
    for n in el.descendants() {
        if n.is_text() {
            if let Some(t) = n.text() {
                out.push_str(t);
            }
        } else if n.is_element() {
            let tag = n.tag_name().name();
            if matches!(tag, "br" | "BR" | "p" | "P" | "div" | "DIV" | "li" | "LI") {
                out.push('\n');
            }
        }
    }
    out
}

fn is_detc_hangul(c: char) -> bool {
    ('\u{AC00}'..='\u{D7A3}').contains(&c) || ('\u{3131}'..='\u{318E}').contains(&c)
}

/// `까지`·`시한으로` 뒤에 관형격·격조사(`까지의`, `까지에`, `까지인`, `까지가` 등)가 붙은
/// 기간 수식어를 배제하고, 공백·문장부호 경계 또는 보조사·계사 결합
/// (`까지는`·`까지도`·`까지만`·`까지라도`·`까지이다`·`시한으로는`) 뒤 경계만 시한으로 인정한다
/// (#140 NB-2, #160 NB-3).
fn detc_deadline_after_ok(matched: &str, after: &str) -> bool {
    if !after.chars().next().is_some_and(is_detc_hangul) {
        return true;
    }
    let auxes: &[&str] = if matched.ends_with("시한으로") {
        &["는", "도", "만"]
    } else {
        &[
            "라도",
            "입니다",
            "이다",
            "이며",
            "이고",
            "는",
            "도",
            "만",
            "로",
        ]
    };
    for aux in auxes {
        if let Some(rest) = after.strip_prefix(aux) {
            return !rest.chars().next().is_some_and(is_detc_hangul);
        }
    }
    false
}

/// 시한 매치 직후(다음 날짜 매치 전, 48자 이내)에 개선입법·개정·잠정적용·효력
/// 유지/상실의 **지시형** 서술이 이어지는지 본다 (#140 NB-1, #160 BLK-1·BLK-2, NB-4).
/// 과거·연혁 서술(`개정된`·`계속 적용되던`·`효력을 유지하는 범위` 등)은 명시적
/// 시한 동작이 아니므로 키워드 뒤 어미로 배제한다.
fn detc_has_deadline_action(after: &str) -> bool {
    let cut = detc_deadline()
        .find(after)
        .map_or(after.len(), |m| m.start());
    let win: String = after[..cut].chars().take(48).collect();
    // (키워드, 그 뒤에 오면 연혁·과거 서술로 보는 어미)
    // `하기로 하였`·`하기로 결정한`·`한다고/하라고 하였`은 종전 결정·연혁 인용이다
    // (#160 재검증 NB-1·NB-2). `결정한다`는 아래 `한`+`다` 가드로 지시형으로 남는다.
    const ACTIONS: &[(&str, &[&str])] = &[
        (
            "개선입법",
            &[
                "이 완료",
                "이 이루어진",
                "이 이루어졌",
                "을 하였",
                "된",
                "하였던",
                "하기로 하였",
                "하기로 결정한",
                "하기로 결정하였",
            ],
        ),
        (
            "개정",
            &[
                "된",
                "되어",
                "되었",
                "하였",
                "한 바",
                "전",
                "하기로 하였",
                "하기로 결정한",
                "하기로 결정하였",
            ],
        ),
        (
            "계속 적용",
            &[
                "되던",
                "되는",
                "되어",
                "된",
                "하던",
                "하는 것",
                " 중",
                "하였",
                "한다고 하였",
                "하라고 하였",
                "하기로 하였",
                "하기로 결정한",
                "하기로 결정하였",
            ],
        ),
        (
            "계속적용",
            &[
                "되던",
                "되는",
                "되어",
                "된",
                "하던",
                "하는 것",
                " 중",
                "하였",
                "한다고 하였",
                "하라고 하였",
                "하기로 하였",
                "하기로 결정한",
                "하기로 결정하였",
            ],
        ),
        (
            "잠정 적용",
            &[
                "되던",
                "되는",
                "되어",
                "된",
                "하던",
                "하는 것",
                " 중",
                "하였",
                "한다고 하였",
                "하라고 하였",
                "하기로 하였",
                "하기로 결정한",
                "하기로 결정하였",
            ],
        ),
        (
            "잠정적용",
            &[
                "되던",
                "되는",
                "되어",
                "된",
                "하던",
                "하는 것",
                " 중",
                "하였",
                "한다고 하였",
                "하라고 하였",
                "하기로 하였",
                "하기로 결정한",
                "하기로 결정하였",
            ],
        ),
        ("적용을 중지", &["된", "되었", "한", "하였"]),
        ("적용중지", &["된", "되었", "한", "하였"]),
        ("효력을 상실", &["한", "하였", "된", "되었"]),
        ("효력 상실", &["한", "하였", "된", "되었"]),
        (
            "한시적으로 적용",
            &[
                "되던",
                "되는",
                "되어",
                "된",
                "하던",
                "하는 것",
                " 중",
                "하였",
                "한다고 하였",
                "하라고 하였",
                "하기로 하였",
                "하기로 결정한",
                "하기로 결정하였",
            ],
        ),
        (
            "계속하여 적용",
            &[
                "되던",
                "되는",
                "되어",
                "된",
                "하던",
                "하는 것",
                " 중",
                "하였",
                "한다고 하였",
                "하라고 하였",
                "하기로 하였",
                "하기로 결정한",
                "하기로 결정하였",
            ],
        ),
        (
            "적용을 계속",
            &[
                "하던",
                "하는 것",
                " 중",
                "하였",
                "한다고 하였",
                "하라고 하였",
                "하기로 하였",
                "하기로 결정한",
                "하기로 결정하였",
            ],
        ),
        (
            "효력은 유지",
            &[
                "하던",
                "하는",
                "한",
                "하였",
                "하기로 하였",
                "하기로 결정한",
                "하기로 결정하였",
            ],
        ),
        (
            "효력이 유지",
            &[
                "하던",
                "하는",
                "한",
                "하였",
                "하기로 하였",
                "하기로 결정한",
                "하기로 결정하였",
            ],
        ),
        (
            "잠정적으로 적용",
            &[
                "되던",
                "되는",
                "되어",
                "된",
                "하던",
                "하는 것",
                " 중",
                "하였",
                "한다고 하였",
                "하라고 하였",
                "하기로 하였",
                "하기로 결정한",
                "하기로 결정하였",
            ],
        ),
        (
            "효력을 유지",
            &[
                "하던",
                "하는",
                "한",
                "하였",
                "하기로 하였",
                "하기로 결정한",
                "하기로 결정하였",
            ],
        ),
        (
            "효력 유지",
            &[
                "하던",
                "하는",
                "한",
                "하였",
                "하기로 하였",
                "하기로 결정한",
                "하기로 결정하였",
            ],
        ),
        // `가진다`는 `가·진·다`라 `가지`가 접두사가 아니다.
        ("효력을 가진", &[" 것", "던"]),
        ("효력을 가지", &["는", "던"]),
        ("효력을 갖", &["던"]),
    ];
    ACTIONS.iter().any(|(kw, past)| {
        win.match_indices(kw).any(|(i, _)| {
            let suffix = &win[i + kw.len()..];
            // `유지한다`·`개정된다`처럼 `한`·`된` 뒤에 `다`가 붙으면 과거형이 아니라 지시형이다.
            !past.iter().any(|p| {
                suffix.starts_with(p)
                    && !((p.ends_with('한') || p.ends_with('된'))
                        && suffix[p.len()..].starts_with('다'))
            })
        })
    })
}

/// 종전 결정 인용·과거 결정 표지. `하기로 결정한`은 `바에 따라` 등
/// 현재 결정 근거 제시와 구분해야 해 `detc_has_history_marker`에서 따로 본다.
const DETC_HISTORY_MARKERS: &[&str] = &[
    "하라고 하였",
    "한다고 하였",
    "다고도 하였",
    "다고 하였",
    "라고도 하였",
    "라고 하였",
    "다고 했",
    "라고 했",
    "하기로 하였",
    "하기로 했",
    "하기로 결정하였",
    "결정했던",
    "결정했었",
    "결정 하였던",
    "결정 했던",
    "결정하였던",
    "결정 하였",
    "의결했던",
    "의결하였던",
    "의결했었",
    "결의했던",
    "결의하였던",
    "」고도 하였",
    "」고 하였",
    "」고 했",
    "’고도 하였",
    "’고 하였",
    "’고 했",
    "”고도 하였",
    "”고 하였",
    "”고 했",
];

/// 절 연결 어미·새 주문 주어에서 끊어, 뒤 절의 연혁 표지가 앞 후보를
/// 오염시키지 않게 한다 (#160 2라운드 NB-2, 3라운드 NB-1). 다만 연결
/// 어미 뒤 연혁 표지가 새 주어·대조 표지(`종전`·`달리`·`위 법률조항은`
/// 등)보다 먼저 오면 그 표지는 후보 자체를 지배하므로 끊지 않는다:
/// `정하였으며 계속 적용하기로 하였던 구법과 달리 …`의 표지를 버리면
/// 연혁 날짜가 실제 시한을 가로챈다. 반대로 `계속 적용하고 종전
/// 결정에서 정하기로 하였던 바와 달리 …`처럼 대조 인용이 먼저 오면
/// 뒤 절 표지가 앞의 실제 시한을 지우지 않게 끊는다.
fn detc_clause_head(s: &str) -> &str {
    let mut cut = s.len();
    for tok in [
        "으나",
        "지만",
        "하며",
        "하면서",
        "면서",
        "는데",
        "하되",
        "으며",
        "이며",
        "하고",
        "이고",
        "한 뒤",
        "한 후",
        "하므로",
        "되므로",
        "인 뒤",
        "인 후",
        "하는 한편",
        "하는 동시에",
        "하는 반면",
        "하는 데 반하여",
        "하는 데 비해",
        "하는 데 반해",
        ", ",
        "위 법률조항은",
        "위 조항은",
        "그러나",
        "다만",
    ] {
        let Some(i) = s.find(tok) else { continue };
        if !matches!(tok, "위 법률조항은" | "위 조항은" | "그러나" | "다만") {
            let after = &s[i + tok.len()..];
            let marker_pos = DETC_HISTORY_MARKERS
                .iter()
                .filter_map(|m| after.find(m))
                .min();
            let contrast_pos = [
                "종전",
                "이전 결정",
                "과거 결정",
                "기존의 결정",
                "기존 결정",
                "달리",
                "그러나",
                "다만",
                "위 법률조항은",
                "위 조항은",
                "이 법률조항은",
                "해당 조문은",
                "구법은",
            ]
            .iter()
            .filter_map(|m| after.find(m))
            .min();
            if let Some(mp) = marker_pos {
                if contrast_pos.is_none_or(|cp| mp < cp) {
                    continue;
                }
                // 대조어가 먼저 와도 표지 뒤에 구법 주어와 새 판결 주어가
                // 이어지면 표지가 후보를 지배한다 (4라운드 NB-1):
                // `정하였으며 달리 계속 적용하기로 하였던 구법과 달리
                // 위 법률조항은 …`의 표지를 버리면 연혁 날짜가 이긴다.
                let after_marker = &after[mp..];
                let old_subject = [
                    "구법",
                    "구 법률조항",
                    "개정 전 조항",
                    "개정 전 법률조항",
                    "종전 조항",
                    "종전의 조항",
                    "옛 조항",
                    "옛 법률조항",
                ]
                .iter()
                .filter_map(|m| after_marker.find(m))
                .min();
                if let Some(op) = old_subject {
                    let after_old = &after_marker[op..];
                    if [
                        "위 법률조항은",
                        "위 조항은",
                        "이 법률조항은",
                        "해당 법률조항은",
                        "해당 조문은",
                        "이 조문은",
                        "이 조항은",
                        "해당 조항은",
                        "본 조항은",
                        "위 법조항은",
                    ]
                    .iter()
                    .any(|m| after_old.contains(m))
                    {
                        continue;
                    }
                }
            }
        }
        cut = cut.min(i);
    }
    &s[..cut]
}

/// 날짜 직후 짧은 구간에 종전 결정 인용·과거 결정 표지(`…하기로 하였던`·
/// `…하기로 했던`·`…결정했던`·`…결정 하였던`·`…다고도/라고도 하였다`)가
/// 있는지 본다 (#160 재검증 NB-1·NB-2, 2라운드 NB-1). 열거식 접미사만으로는
/// 결합형 연혁을 놓치므로 동작 키워드와 무관하게 표지 자체를 보되, 스캔은
/// 절 경계(`detc_clause_head`)에서 끊어 뒤 절 표지의 과잉 거부를 막는다
/// (2라운드 NB-2). `하기로 결정한다`와 현재 결정을 근거로 드는
/// `하기로 결정한 바에 따라`는 지시형이라 표지로 치지 않는다.
fn detc_has_history_marker(after: &str) -> bool {
    // 다음 문장·다음 날짜의 연혁 표지가 이 후보를 오염시키지 않게 끊는다.
    let cut = detc_deadline()
        .find(after)
        .map_or(after.len(), |m| m.start());
    // 절 경계(`detc_clause_head`)가 뒤 절 오염을 막으므로, 지배 표지가
    // 40자 경계에서 잘리지 않게 넉넉히 본다 (4라운드 NB-1).
    let head: String = after[..cut]
        .chars()
        .take(72)
        .take_while(|c| !matches!(c, '.' | ';' | '\n'))
        .collect();
    let head = detc_clause_head(&head);
    if DETC_HISTORY_MARKERS.iter().any(|m| head.contains(m)) {
        return true;
    }
    // `하기로 결정한` 뒤에 `다`가 붙으면 `결정한다`(지시형)이고,
    // `바에 따라`·`바대로`가 붙으면 현재 결정의 근거 제시라 연혁이 아니다.
    // `결정한 구법`처럼 과거 결정이 구법을 수식할 때만 연혁이다 (2라운드 NB-2).
    let mut from = 0;
    while let Some(rel) = head[from..].find("하기로 결정한") {
        let end = from + rel + "하기로 결정한".len();
        let suffix = &head[end..];
        if !suffix.starts_with('다')
            && !suffix.starts_with(" 바에 따라")
            && !suffix.starts_with(" 바대로")
            && !suffix.starts_with(" 바에 의하여")
        {
            return true;
        }
        from = end;
    }
    false
}

/// 날짜 직후 서술 자체가 연혁·과거 적용기간(`…까지 개정된`·`…까지 적용되는 것`·
/// `…까지 행하여진 처분`)인지 본다. 이런 날짜는 뒤에 지시형 서술이 있어도
/// 개선입법 시한이 아니다 (#160 BLK-1, NB-4).
fn detc_is_history_deadline(after: &str) -> bool {
    if detc_has_history_marker(after) {
        return true;
    }
    let mut rest = after.trim_start();
    for aux in [
        "라도",
        "입니다",
        "이다",
        "이며",
        "이고",
        "는",
        "도",
        "만",
        "로",
    ] {
        if let Some(r) = rest.strip_prefix(aux) {
            rest = r.trim_start();
            break;
        }
    }
    // `시한으로 계속 적용되는 것이고 …`는 `계속 적용하고`와 같은
    // 지시형 연결이라 연혁이 아니다 (3라운드 NB-1). `까지 적용되는 것`
    // 명사형 적용기간과 구분한다.
    if [
        "계속 적용되는 것이고",
        "계속 적용되는 것이며",
        "계속적용되는 것이고",
        "잠정 적용되는 것이고",
        "잠정 적용되는 것이며",
    ]
    .iter()
    .any(|m| rest.starts_with(m))
    {
        return false;
    }
    [
        "개정된",
        "개정되어",
        "개정되었",
        "계속 적용되",
        "계속적용되",
        "잠정 적용되",
        "잠정적용되",
        "적용되던",
        "적용되는",
        "적용되어",
        "시행되던",
        "시행되는",
        "행하여진",
        "행해진",
        "이루어진",
        "이루어졌",
        "효력을 상실하였",
        "효력을 유지하던",
        "효력을 유지하는",
        "된 것",
        "되던",
        "되는 것",
    ]
    .iter()
    .any(|m| rest.starts_with(m))
}

/// `2020년 1월 1일부터 2021년 12월 31일까지`·`2020. 1. 1.부터 2021. 12. 31.까지`처럼
/// 앞선 날짜 범위 시작(`부터`·`에서`·`내지`·`~`)에 묶인 적용기간 종료일인지 판별한다 (#140 NB-1).
fn detc_is_date_range_end(before: &str, after: &str) -> bool {
    // 종료일 뒤 서술이 기간 수식(`과세기간에 관한 … 제2조`)이면 개입어
    // 길이·적용 표지와 무관하게 적용기간 종료일이고, 반대로 주제가
    // 전환된 절(`이 규정은 …까지이다`)의 계사 종료일은 실제 시한이다
    // (#160 2라운드 NB-3 양방향 누수).
    let after_head = after.trim_start();
    // `해당 과세기간에 관한`·`그 기간에 관한`처럼 지시 수식어가 앞에
    // 붙어도 기간 수식이다 (3라운드 NB-2).
    let period_head = [
        "해당하는 ",
        "이러한 ",
        "그러한 ",
        "이와 같은 ",
        "그 해의 ",
        "해당 연도의 ",
        "그 연도의 ",
        "해당 ",
        "그 ",
        "위 ",
        "같은 ",
    ]
    .iter()
    .find_map(|pre| after_head.strip_prefix(pre))
    .unwrap_or(after_head);
    let period_after = [
        "과세기간",
        "사업연도",
        "기간에",
        "기간 동안",
        "기간을",
        "에 관한",
        "에 적용",
        "적용되는",
        "적용되며",
        "행하여진",
        "행해진",
    ]
    .iter()
    .any(|m| period_head.starts_with(m))
        // 지시 수식어 열거를 놓쳐도 앞부분의 기간 명사+`에 관한`은
        // 기간 수식이다 (5라운드 NB-2).
        || [
            "과세기간에 관한",
            "과세연도에 관한",
            "회계연도에 관한",
            "사업연도에 관한",
            "기간에 관한",
        ]
            .iter()
            .any(|m| {
                after_head
                    .char_indices()
                    .nth(24)
                    .map_or(after_head, |(i, _)| &after_head[..i])
                    .contains(m)
            });
    // `까지로 한다`·`까지로 정한다`도 계사 종료일과 같은 지시형 종결이다.
    let predicate_after = after_head.is_empty()
        || after_head.starts_with(['.', ';'])
        || after_head.starts_with("이다")
        || after_head.starts_with("입니다")
        || after_head.starts_with("로 한다")
        || after_head.starts_with("로 정한다")
        || after_head.starts_with("로 정함")
        || after_head.starts_with("로정함")
        || after_head.starts_with("로 본다")
        || after_head.starts_with("로본다")
        || after_head.starts_with("로 간주한다")
        || after_head.starts_with("로간주한다")
        || after_head.starts_with("로 의제한다")
        || after_head.starts_with("로의제한다")
        || after_head.starts_with("로한다")
        || after_head.starts_with("로정한다");
    for sep in ["부터", "에서", "내지", "~", "∼", "～"] {
        let mut from = 0;
        while let Some(rel) = before[from..].find(sep) {
            let at = from + rel;
            let pre = before[..at].trim_end().trim_end_matches('.');
            let intervening = &before[at + sep.len()..];
            let date_like_start = pre
                .chars()
                .next_back()
                .is_some_and(|c| is_decimal(c) || matches!(c, '일' | '월' | '년'));
            // `선고일부터 …까지`는 잠정 효력 기간의 시작이라 종료일을 버리지 않는다.
            let interim_start = ["선고일", "공포일", "결정일", "선언일"]
                .iter()
                .any(|p| pre.ends_with(p));
            // 짧은 개입어는 그대로 범위 종료일이다. 긴 개입어(최대 64자)는
            // 적용기간 서술(`시행되어 … 적용되며 그 효력이 이어져`)이 이어질 때만
            // 범위 종료일로 본다. 판결·주문 표지가 끼면 새 주문 서술이
            // 시작된 것이라 뒤 날짜를 버리지 않되, `법률조항이 적용되며`처럼
            // 적용 서술의 주어인 맨몸 `법률`·`조항`은 판결 표지가 아니다
            // (#160 재검증 NB-3, 2라운드 NB-3).
            let intervening_len = intervening.chars().count();
            let ruling_guard = [
                "헌법",
                "위 법률조항",
                "위 조항",
                "개선입법",
                "계속 적용한다",
                "계속 적용하여야",
                "잠정",
                "선고",
                "그러나",
                "다만",
                "아니하나",
                "합치되지",
                "위반된다",
            ]
            .iter()
            .any(|m| intervening.contains(m));
            // 주제 전환(`이 규정은`·`법률조항은` 등) 뒤 계사 종료일은
            // 적용기간 서술이 끼어 있어도 실제 시한이다 (2라운드 NB-3).
            let subject_reset = predicate_after
                && [
                    "이 규정은",
                    "위 법률조항은",
                    "위 조항은",
                    "이 법률조항은",
                    "해당 법률조항은",
                    "법률조항은",
                    "해당 조문은",
                    "이 조문은",
                    "조문은",
                    "이 법은",
                    "해당 법령은",
                    "이 법령은",
                    "법령은",
                    "조항은",
                    "규정은",
                    "법률은",
                ]
                .iter()
                .any(|m| intervening.contains(m));
            let long_range = intervening_len <= 64
                && [
                    "시행되",
                    "시행된",
                    "적용되",
                    "적용되며",
                    "적용된",
                    "이어져",
                    "효력",
                    "과세기간",
                    "사업연도",
                ]
                .iter()
                .any(|m| intervening.contains(m))
                && !ruling_guard;
            if date_like_start
                && !interim_start
                && !subject_reset
                && !intervening.contains(['.', ';', '\n'])
                && (intervening_len <= 16
                    || long_range
                    || (period_after && intervening_len <= 64 && !ruling_guard))
            {
                return true;
            }
            from = at + sep.len();
        }
    }
    false
}

/// 괄호 앞 절이 종전·이전 결정 인용이나 과거 완료 서술인지 본다.
/// 전환 표지(`달리`·`그러나`·`다만`·`아니하나`)는 뒤에 새 판결 주어·
/// 지시형 서술이 올 때만 절단한다: `이전 결정에서 달리 정한 대로
/// 구법은 (…)`의 `달리 정한 대로`는 연혁 인용 자체라, 절단하면
/// `이전 결정` 표지가 지워져 거짓 시한이 구제된다 (3라운드 BLK-1).
/// 판결 주어(`위 법률조항은`·`이 법률조항은`·`해당 조문은` 등) 자체는
/// 새 주문 절의 시작이라 그 뒤 구간만 본다. 연혁을 대조한 뒤 새로
/// 정한 시한(`종전 결정과 달리 위 법률조항은 (…) 계속 적용한다`)은
/// 거부하지 않는다.
const RULING_SUBJECTS: &[&str] = &[
    "위 법률조항은",
    "위 조항은",
    "이 법률조항은",
    "해당 법률조항은",
    "해당 조문은",
    "이 조문은",
    "이 조항은",
    "해당 조항은",
    "본 조항은",
    "위 법조항은",
    "위 조문은",
    "본 법률조항은",
    "해당 법조항은",
];

fn detc_paren_history_before(before: &str) -> bool {
    // 연혁 부사구가 판결 주어 절을 지배하면(`종전 결정에 따르면,
    // 위 법률조항은 (…)`) 판결 주어 절단으로 표지를 지우지 않는다
    // (8라운드 BLK-1). `종전 결정과 달리 위 …` 대조 구제는 유지한다.
    if let Some(rp) = RULING_SUBJECTS.iter().filter_map(|m| before.find(m)).min() {
        let prefix = &before[..rp];
        let history_ref = ["종전", "이전 결정", "과거 결정", "선행 결정", "기존 결정"]
            .iter()
            .any(|m| prefix.contains(m));
        let adverbial = [
            "에 따르면",
            "에 의하면",
            "의 취지",
            "바에 의하여",
            "에 따라",
            "대로",
            "하였으므로",
        ]
        .iter()
        .any(|m| prefix.contains(m));
        let contrast_rescue = prefix.contains("과 달리") || prefix.contains("와 달리");
        if history_ref && adverbial && !contrast_rescue {
            return true;
        }
    }
    let mut seg = before;
    for tok in RULING_SUBJECTS {
        if let Some(i) = seg.rfind(tok) {
            seg = &seg[i + tok.len()..];
        }
    }
    for tok in ["달리", "그러나", "다만", "아니하나"] {
        if let Some(i) = seg.rfind(tok) {
            let after = seg[i + tok.len()..]
                .trim_start()
                .trim_start_matches([',', ';'])
                .trim_start();
            // 대조 뒤 절 자체가 연혁 인용(`달리 계속 적용하기로 한
            // 구법은 …`)이면 지시형 단어로 시작해도 절단하지 않는다
            // (4라운드 BLK-1). 새 판결 주어가 연혁 표지보다 먼저 올
            // 때만 새 주문 절로 본다.
            let history_in_after = [
                "구법은",
                "구법도",
                "구 법률조항은",
                "구 조항은",
                "개정 전 조항은",
                "개정 전 법률조항은",
                "하기로 한",
                "하기로 정한",
                "옛 조항은",
                "종전 조항은",
                "종전의 조항은",
                "종전 법률조항은",
                "구법이",
                "유지하던",
                "적용하던",
                "하기로 하였던",
                "하기로 했던",
                "하였던",
                "했었던",
                "의결했던",
            ]
            .iter()
            .filter_map(|m| after.find(m))
            .min();
            let ruling_in_after = RULING_SUBJECTS.iter().filter_map(|m| after.find(m)).min();
            let history_governs =
                history_in_after.is_some_and(|hp| ruling_in_after.is_none_or(|rp| hp < rp));
            let new_ruling = !history_governs
                && (after.is_empty()
                    || RULING_SUBJECTS.iter().any(|m| after.starts_with(m))
                    || [
                        "계속",
                        "효력",
                        "개선입법",
                        "잠정",
                        "개정하여야",
                        "개정한다",
                        "적용한다",
                        "적용된다",
                    ]
                    .iter()
                    .any(|m| after.starts_with(m)));
            if new_ruling {
                seg = &seg[i + tok.len()..];
            }
        }
    }
    [
        "종전",
        "이전 결정",
        "과거 결정",
        "과거의 결정",
        "선행 결정",
        "기존 결정",
        "기존의 결정",
        "옛 결정",
        "종래 결정",
        "구 결정",
        "앞선 결정",
        "개정되었다",
        "개정되었",
        "개정됐다",
        "이루어졌",
        "이루어진",
        "효력을 상실하였",
        "효력을 상실했다",
        "상실하였다",
        "상실했다",
        "개정된 바",
        "효력을 잃",
        "효력 상실",
        "폐지되었",
        "폐지됐다",
        "폐지된",
        "실효되었",
        "실효됐다",
        "적용되던",
        "다고도 하였",
        "다고 하였",
        "라고도 하였",
        "라고 하였",
        "다고 했",
        "라고 했",
        "구법은",
        "구법도",
        "구법 역시",
        "구 법률조항은",
        "옛 조항은",
        "종전의 조항은",
        "종전 법률조항은",
        "개정 전 조항은",
        "개정되기 전 조항은",
    ]
    .iter()
    .any(|m| seg.contains(m))
}

/// 괄호 안이 날짜+`시한으로`만으로 이뤄진 명시 시한(`(2027년 12월 31일을 시한으로)`)은
/// 연혁 괄호와 달리 마스킹에서 구제한다 (#160 NB-3). 다만 구제는 위치·맥락에
/// 민감해야 한다 (#160 재검증·2라운드 BLK-1): 따옴표·`「」` 인용 안이거나,
/// 앞 절이 종전·이전 결정 인용·과거 완료 서술이거나, 괄호 뒤 꼬리가 연혁
/// 서술(`개정되었다`·`계속 적용되던`·`개선입법이 이루어졌다`)이면 구제하지
/// 않는다. 문장 끝 괄호는 앞 절에 지시형 서술(`계속 적용한다`·`시한은` 등)이
/// 있을 때만 구제한다. 후보가 여럿이면 첫 후보를 맹목 반환하지 않고
/// 자기 절의 판결 주어·지시형 꼬리 점수가 높은 쪽을 고르고, 동점에서는
/// 구법 주어 후보가 이기지 못한다.
/// 순위에서는 마스킹되지 않은 후보(순위 1~3) 전부를 이기지 못한다(호출부 참조).
fn detc_paren_explicit_deadline(sent: &str) -> Option<String> {
    let chars: Vec<char> = sent.chars().collect();
    let sb = char_bytes(sent);
    // (점수, 괄호 위치, 날짜, 구법 주어 후보인지)
    let mut best: Option<(i32, usize, String, bool)> = None;
    // 판결 주어. 꼬리 선행 주어와 자기 절 점수에서 공통으로 쓴다.
    for (a, b) in balanced_paren_spans(sent) {
        // 따옴표 인용 구간 안의 괄호는 인용된 연혁이라 구제하지 않는다.
        let paren_byte = sb[a];
        let quoted = detc_mask_rxs().iter().any(|rx| {
            rx.find_iter(sent)
                .any(|m| m.start() <= paren_byte && paren_byte < m.end())
        });
        // `「…」`·`『…』` 인용 안의 괄호도 마찬가지다 (법령명 인용과 달리
        // 전역 마스킹하지 않고 구제 판정에서만 본다).
        let before: String = chars[..a].iter().collect();
        let in_bracket_quote = [("「", "」"), ("『", "』")].iter().any(|(open, close)| {
            before
                .rfind(open)
                .is_some_and(|o| before.rfind(close).is_none_or(|c| c < o))
        });
        // 연혁 검사는 후보 자기 절만 본다 (5라운드 BLK-1): 앞 절의
        // 연혁 주어가 뒤의 실제 후보까지 거부하면 안 된다.
        let own_start = [
            ", ",
            "; ",
            "하고 ",
            "이고 ",
            "으며 ",
            "으나 ",
            "지만 ",
            "하며 ",
            "면서 ",
            "는데 ",
            "하나 ",
            "하되 ",
            "하더라도 ",
            "할지라도 ",
            ". ",
        ]
        .iter()
        .filter_map(|sep| before.rfind(sep).map(|i| i + sep.len()))
        .max()
        .unwrap_or(0);
        let own_clause = &before[own_start..];
        // 쉼표가 주어·연혁 부사구 뒤의 단순 휴지이면 자기 절을 끊지
        // 않는다 (6라운드 BLK-1): `종전의 조항은, (…)`·`…에 따라, (…)`는
        // 앞 구간에 술어가 없어 후보를 지배한다. 앞 구간에 술어가 있는
        // 5라운드 형태(`… 계속 적용한다, 계속 적용한다 (2027…)`)는
        // 자기 절만 본다.
        let history_seg: &str =
            if own_start > 0 && before[..own_start].trim_end().ends_with(',') && {
                let prev = before[..own_start].trim_end().trim_end_matches(',');
                // 앞 구간에 자체 술어가 없으면 쉼표는 휴지일 뿐이다:
                // 어미 열거가 아니라 술어 종결 존재로 판단한다
                // (7라운드 BLK-1).
                ![
                    "한다",
                    "된다",
                    "가진다",
                    "하였다",
                    "되었다",
                    "폐지됐다",
                    "실효됐다",
                    "상실했다",
                    "이다",
                    "바 있다",
                    "왔다",
                    "있다",
                ]
                .iter()
                .any(|m| prev.trim_end().ends_with(m))
            } {
                &before
            } else {
                own_clause
            };
        if quoted || in_bracket_quote || detc_paren_history_before(history_seg) {
            continue;
        }
        let inner: String = chars[a + 1..b.saturating_sub(1)].iter().collect();
        let inner = inner.trim();
        let Some(d) = detc_deadline().captures(inner) else {
            continue;
        };
        let Some(m0) = d.get(0) else { continue };
        if m0.start() != 0 || m0.end() != inner.len() || !m0.as_str().ends_with("시한으로") {
            continue;
        }
        let (y, m, day) = if let (Some(y), Some(m), Some(day)) = (d.get(1), d.get(2), d.get(3)) {
            (y, m, day)
        } else if let (Some(y), Some(m), Some(day)) = (d.get(4), d.get(5), d.get(6)) {
            (y, m, day)
        } else if let (Some(y), Some(m), Some(day)) = (d.get(7), d.get(8), d.get(9)) {
            (y, m, day)
        } else {
            continue;
        };
        let ymd = (
            small_int(y.as_str()),
            small_int(m.as_str()),
            small_int(day.as_str()),
        );
        if !p_valid(ymd) {
            continue;
        }
        let tail: String = chars[b..].iter().collect();
        let tail = tail.trim_start();
        // 꼬리는 지시형 동작으로 시작해야 한다. 연혁 꼬리(`개정되었다`·
        // `계속 적용되던`·`개선입법이 이루어졌다`·`계속 적용하라고 하였다`)는
        // 과거 어미 배제와 연혁 표지로 걸러진다. 검사는 꼬리 절 머리까지만
        // 보아 뒤 절의 지시형 서술이 연혁 꼬리를 구제하지 못하게 한다.
        // 주어 선행 꼬리(`(…) 위 법률조항은 계속 적용한다`)는 주어를
        // 떼고 본다. `그때까지 계속 적용한다`도 지시형 꼬리다 (3라운드 NB-3).
        let tail_body = RULING_SUBJECTS
            .iter()
            .find_map(|subj| tail.strip_prefix(subj))
            .map_or(tail, |rest| rest.trim_start());
        let tail_head = detc_clause_head(tail_body);
        // 꼬리 시작 열거를 놓쳐도 절 머리 안에 지시형 동작구가 있고
        // 구법 주어로 시작하지 않으면 지시형 꼬리다 (5라운드 NB-3).
        let old_tail = [
            "구법은",
            "구법도",
            "구 법률조항은",
            "개정 전 조항은",
            "종전 조항은",
            "종전의 조항은",
            "옛 조항은",
        ]
        .iter()
        .any(|m| tail_body.starts_with(m));
        let history_comparison = [
            "구법과",
            "옛 조항과",
            "옛 법률조항과",
            "개정 전 조항과",
            "종전 조항과",
            "종전의 조항과",
            "구 법률조항과",
            "이전 조항과",
            "구법에서 정한 바와",
            "구 조항과",
            "이전 법률조항과",
            "구법의 경우와",
        ]
        .iter()
        .any(|m| tail_head.contains(m))
            && ["마찬가지로", "같이", "동일하게", "다름없이"]
                .iter()
                .any(|m| tail_head.contains(m));
        let directive_tail = !old_tail
            && !history_comparison
            && (["계속", "개선입법", "개정", "효력", "잠정"]
                .iter()
                .any(|kw| tail_body.starts_with(kw))
                || [
                    "계속 적용",
                    "계속하여 적용",
                    "적용을 계속",
                    "개정하여야",
                    "효력이 유지",
                    "효력은 유지",
                    "잠정적으로 적용",
                    "입법자는",
                    "국회는",
                    "당분간",
                    "한시적으로 적용",
                    "한시적으로 효력",
                ]
                .iter()
                .any(|m| tail_head.contains(m))
                || [
                    "그때까지",
                    "그 때까지",
                    "이때까지",
                    "그 시점까지",
                    "그 날까지",
                    "그날까지",
                    "입법자가",
                    "개정할 때까지",
                    "개선입법이 이루어질 때까지",
                ]
                .iter()
                .any(|kw| tail.starts_with(kw)))
            && detc_has_deadline_action(tail_head)
            && !detc_has_history_marker(tail_head)
            && !["종전", "이전 결정", "과거 결정", "기존의 결정", "기존 결정"]
                .iter()
                .any(|m| tail_head.contains(m));
        // 문장 끝 괄호는 앞 절 자체가 지시형일 때만 구제한다. 앞 절이
        // 연혁이면 위에서 이미 거부됐고, 지시형 근거가 전혀 없는 맨몸
        // 문장 끝 괄호(`구법은 (…시한으로)`)도 구제하지 않는다.
        // 절 끝 괄호(쉼표 뒤 새 절)도 문장 끝과 같이 앞 절 지시형으로 구제한다.
        let sentence_final = tail.is_empty() || tail.starts_with(['.', ';', ',']);
        let directive_before = [
            "계속 적용한다",
            "계속 적용된다",
            "계속 적용하여야",
            "효력을 유지한다",
            "효력을 유지된다",
            "효력이 유지된다",
            "효력을 가진다",
            "잠정 적용한다",
            "잠정 적용된다",
            "개선입법을 하여야",
            "개선입법이 이루어져야",
            "개정하여야",
            "시한은",
            "위 법률조항은",
            "위 조항은",
            "이 법률조항은",
            "해당 법률조항은",
            "해당 조문은",
            "이 조문은",
            "이 조항은",
            "해당 조항은",
            "본 조항은",
        ]
        .iter()
        .any(|m| before.contains(m));
        if !directive_tail && !(sentence_final && directive_before) {
            continue;
        }
        // 점수는 후보 자기 절만 본다: 앞 절의 `위 법률조항`이 뒤의
        // `구법은 (…)` 연혁 괄호 점수를 올려 동점을 만들면 안 된다
        // (3라운드 BLK-1). 동점에서는 구법 주어 후보가 이기지 못하고,
        // 그 외에는 먼저 나온 후보를 유지한다.
        let old_subject = [
            "구법은",
            "구법도",
            "구 법률조항은",
            "구 조항은",
            "개정 전 조항은",
            "개정 전 법률조항은",
            "종전 조항은",
            "종전의 조항은",
            "종전 법률조항은",
            "옛 조항은",
            "개정되기 전 조항은",
            "개정되기 전 법률조항은",
            "구법이",
        ]
        .iter()
        .any(|m| own_clause.contains(m));
        let mut score = 0i32;
        if RULING_SUBJECTS.iter().any(|m| own_clause.contains(m))
            || own_clause.contains("위 법률조항")
            || own_clause.contains("위 조항")
        {
            score += 2;
        }
        if directive_tail || (sentence_final && directive_before) {
            score += 1;
        }
        if old_subject {
            score -= 2;
        }
        let cand = (
            score,
            a,
            format!("{:04}{:02}{:02}", ymd.0, ymd.1, ymd.2),
            old_subject,
        );
        if best
            .as_ref()
            .is_none_or(|(bs, _, _, bold)| cand.0 > *bs || (cand.0 == *bs && *bold && !cand.3))
        {
            best = Some(cand);
        }
    }
    best.map(|(_, _, d, _)| d)
}

/// 주문 문장에서 개선입법 시한 날짜(`YYYYMMDD`)를 읽는다 (#24, #140 NB-1·NB-2, #160).
/// 괄호 연혁·따옴표 인용(`detc_mask`), 관형격 `까지의`·`까지에` 구문, 선행 적용기간
/// (`…부터 …까지`), 연혁 서술(`…까지 개정된`·`…까지 적용되는 것`)을 시한에서 제외한다.
/// 후보 순위는 `시한으로`(3) > `까지`+지시형 동작(2) > 일반 `까지`(1)이며,
/// 같은 순위에서는 먼저 나온 날짜를 쓴다. 연혁 날짜가 뒤의 실제 시한을 가로채지 않는다.
/// 괄호 구제 후보는 순위 0으로 강등해 마스킹되지 않은 후보(순위 1~3)
/// 전부를 위치와 무관하게 이기지 못한다 (#160 2라운드 BLK-1).
fn detc_deadline_of(sent: &str) -> Option<String> {
    let sb = char_bytes(sent);
    let (ms, _) = detc_mask(sent, &sb);
    // (순위, 마스킹되지 않은 후보인지, 날짜)
    let mut best: Option<(u8, bool, String)> =
        detc_paren_explicit_deadline(sent).map(|d| (0, false, d));
    for d in detc_deadline().captures_iter(&ms) {
        let Some(m0) = d.get(0) else {
            continue;
        };
        let start = m0.start();
        // 다섯 자리 이상 숫자의 뒷부분을 연도로 읽지 않는다 (`12026년` 등).
        if ms[..start].chars().next_back().is_some_and(is_decimal) {
            continue;
        }
        let (y, m, day) = if let (Some(y), Some(m), Some(day)) = (d.get(1), d.get(2), d.get(3)) {
            (y, m, day)
        } else if let (Some(y), Some(m), Some(day)) = (d.get(4), d.get(5), d.get(6)) {
            (y, m, day)
        } else if let (Some(y), Some(m), Some(day)) = (d.get(7), d.get(8), d.get(9)) {
            (y, m, day)
        } else {
            continue;
        };
        let ymd = (
            small_int(y.as_str()),
            small_int(m.as_str()),
            small_int(day.as_str()),
        );
        if !p_valid(ymd) {
            continue;
        }
        let matched = m0.as_str();
        let after = &ms[m0.end()..];
        if !detc_deadline_after_ok(matched, after) {
            continue;
        }
        if detc_is_history_deadline(after) {
            continue;
        }
        let tier: u8 = if matched.ends_with("시한으로") {
            3
        } else if detc_has_deadline_action(after) {
            2
        } else {
            1
        };
        if tier == 1 && detc_is_date_range_end(&ms[..start], after) {
            continue;
        }
        if best
            .as_ref()
            .is_none_or(|(t, unmasked, _)| tier > *t || (tier == *t && !unmasked))
        {
            best = Some((tier, true, format!("{:04}{:02}{:02}", ymd.0, ymd.1, ymd.2)));
        }
    }
    best.map(|(_, _, d)| d)
}

fn detc_targets(
    jumun: &str,
    ck: &Checker,
    mut acc: Option<&mut DetcWitnessAcc>,
) -> R<Vec<(&'static str, Vec<DetcTarget>)>> {
    let mut out: Vec<(&'static str, Vec<DetcTarget>)> = Vec::new();
    let mut last_hbh: Option<usize> = None;
    let mut last_law: Option<(usize, bool)> = None;
    // 이어진 절(같은 문장의 둘째 절부터)은 앞 절 법령 문맥을 물려받는다.
    // 절을 나누기 전에는 한 문장 안에서 법령 귀속이 뒤 조까지 유지됐으므로,
    // `같은 법` 표지 없는 맨몸 `제N조`도 앞 절 법령으로 귀속해야 한다.
    let mut sents: Vec<(String, bool)> = Vec::new();
    for sent in detc_split_sents(jumun) {
        for (i, clause) in detc_clause_split(sent).into_iter().enumerate() {
            sents.push((clause.to_string(), i > 0));
        }
    }
    // 상속은 같은 문장 앞 절이 법령 문맥을 세웠을 때만 한다. 새 문장 첫 절이
    // 맨몸이라 문맥을 못 세웠는데 둘째 절이 이전 문장 법령을 물려받으면,
    // 단일 절 새 문장의 맨몸 조와 귀속이 달라진다.
    let mut sent_law_established = false;
    for (sent, continuation) in &sents {
        let sent = sent.as_str();
        let continuation = *continuation;
        if !continuation {
            sent_law_established = false;
        }
        if strip(sent).is_empty() {
            continue;
        }
        let ruling = detc_rulings()
            .iter()
            .find(|(_, rx)| rx.is_match(sent).unwrap_or(false))
            .map(|(k, _)| *k);
        // 새 주문 항(`1.`·`가.`·`(1)` 등)이 시작되거나 비선고 각하·기각 주문 문장이 오면
        // 앞선 헌법불합치에 대한 시한·잠정적용 폴백 연결을 끊는다 (#140 NB-1, #160 NB-1).
        if (!continuation && detc_disposition_item_rx().is_match(sent))
            || (ruling.is_none() && detc_dismiss_rx().is_match(sent))
        {
            last_hbh = None;
        }
        let dl = detc_deadline_of(sent);
        let interim = if detc_interim_stop().is_match(sent) {
            "적용중지"
        } else if detc_interim_cont().is_match(sent) {
            "계속적용"
        } else {
            ""
        };
        // 잠정 적용 문구는 위헌 절 자기 것일 수 있어, 시한과 함께 실렸거나
        // 합헌·한정합헌·무판정 절에 실렸을 때만 앞선 불합치로 이어 준다.
        let carry_interim =
            dl.is_some() || matches!(ruling, None | Some("합헌") | Some("한정합헌"));
        if ruling != Some("헌법불합치") {
            if let Some(idx_h) = last_hbh {
                if dl.is_some() || (carry_interim && !interim.is_empty()) {
                    for t in &mut out[idx_h].1 {
                        if let Some(ref d) = dl {
                            if t.deadline.is_empty() {
                                t.deadline = d.clone();
                            }
                        }
                        if carry_interim && t.interim.is_empty() {
                            t.interim = interim;
                        }
                    }
                }
            }
        }
        let Some(ruling) = ruling else {
            if let Some(idx_h) = last_hbh {
                if dl.is_some() || !interim.is_empty() {
                    for t in &mut out[idx_h].1 {
                        if let Some(ref d) = dl {
                            if t.deadline.is_empty() {
                                t.deadline = d.clone();
                            }
                        }
                        if t.interim.is_empty() {
                            t.interim = interim;
                        }
                    }
                }
            }
            continue;
        };
        let mut targets = Vec::new();
        if ruling == "위헌" || ruling == "헌법불합치" {
            let sb = char_bytes(sent);
            let (ms, mb) = detc_mask(sent, &sb);
            let ms_len_c = mb.len() - 1;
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
            let (mut cur, mut cur_old) = if continuation && sent_law_established {
                match last_law {
                    Some((li, old)) => (Some(li), old),
                    None => (None, false),
                }
            } else {
                (None, false)
            };
            let mut last_art_ctx: Option<(usize, Code, bool, i64, Code)> = None;
            let mut pos_c = 0usize;
            let mut open_qual = false;
            let n_bounds = unit_bounds.len();
            for bi in 0..=n_bounds {
                let (end_c, next_pos_c) = if bi < n_bounds {
                    unit_bounds[bi]
                } else {
                    (ms_len_c, ms_len_c)
                };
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
                // 한 단위 안의 모든 조(`제1조부터 제3조까지` 등)를 순회한다 (#554).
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
                        let u_q_ms = &ms[mb[u0]..mb[qpos_c]];
                        let subs = parse_detc_subunits(u_q_ms, prev_para, prev_item, true)?;
                        if !subs.is_empty() {
                            let unit_full = strip(&sent[sb[u0]..sb[u1]]);
                            let unit: String = unit_full.chars().take(200).collect();
                            let deadline = if ruling == "헌법불합치" {
                                dl.clone().unwrap_or_default()
                            } else {
                                String::new()
                            };
                            let base_partial = detc_partial_rx().is_match(&ms[mb[u0]..mb[u1]]);
                            let phrases = detc_phrases(sent, &sb, &ms, &mb, u0, u1);
                            for (para, item, has_mok) in subs {
                                last_art_ctx =
                                    Some((li, prev_code.clone(), prev_old, para, item.clone()));
                                let partial = base_partial || has_mok;
                                if has_mok
                                    && targets.last().is_some_and(|t: &DetcTarget| {
                                        t.law_idx == li
                                            && t.code == *prev_code
                                            && t.old == prev_old
                                            && t.para == para
                                            && t.item == item
                                            && t.partial == partial
                                            && t.phrases == phrases
                                    })
                                {
                                    continue;
                                }
                                targets.push(DetcTarget {
                                    law_idx: li,
                                    code: prev_code.clone(),
                                    old: prev_old,
                                    para,
                                    item,
                                    partial,
                                    phrases: phrases.clone(),
                                    unit: unit.clone(),
                                    deadline: deadline.clone(),
                                    interim,
                                });
                            }
                        }
                    }
                    continue;
                }
                let mut prev_cap: Option<(usize, usize, Code)> = None;
                for ci in 0..caps.len() {
                    let (am_s_c, am_e_c, ref code) = caps[ci];
                    let next_s_c = if ci + 1 < caps.len() {
                        caps[ci + 1].0
                    } else {
                        u1
                    };
                    let (li_opt, old, name_end_c) =
                        detc_law_before(ck, &ms, &mb, am_s_c, acc.as_deref_mut());
                    if let Some(li) = li_opt {
                        let between = &sent[sb[name_end_c]..sb[am_s_c]];
                        cur = Some(li);
                        cur_old = old || detc_old_rx().is_match(between);
                        last_law = Some((li, cur_old));
                        sent_law_established = true;
                    } else if let Some((lli, lold)) = last_law {
                        let pre_lo = am_s_c.saturating_sub(24);
                        if detc_same_law_before(&ms[mb[pre_lo]..mb[am_s_c]]) {
                            cur = Some(lli);
                            cur_old = lold || detc_old_rx().is_match(&sent[sb[pre_lo]..sb[am_s_c]]);
                            sent_law_established = true;
                        }
                    }
                    let Some(li) = cur else {
                        last_art_ctx = None;
                        continue;
                    };
                    let add_lo = u0.max(am_s_c.saturating_sub(10));
                    if detc_addenda_rx().is_match(&ms[mb[add_lo]..mb[am_s_c]]) {
                        last_art_ctx = None;
                        continue;
                    }
                    let unit_full = strip(&sent[sb[u0]..sb[u1]]);
                    let unit: String = unit_full.chars().take(200).collect();
                    let deadline = if ruling == "헌법불합치" {
                        dl.clone().unwrap_or_default()
                    } else {
                        String::new()
                    };
                    // `제A조부터 제B조까지`·`제A조 내지 제B조` 범위 전개 (#554, #583)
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
                                if let Some(idx) = ck.idx(&ck.laws[li].id) {
                                    let mut mids: Vec<Code> = idx
                                        .iter()
                                        .filter(|(c, arts)| {
                                            *c > p_code
                                                && *c < code
                                                && arts.iter().any(|a| !a.deleted)
                                        })
                                        .map(|(c, _)| c.clone())
                                        .collect();
                                    mids.sort();
                                    for mc in mids {
                                        targets.push(DetcTarget {
                                            law_idx: li,
                                            code: mc,
                                            old: cur_old,
                                            para: 0,
                                            item: Code::S(0),
                                            partial: false,
                                            phrases: vec![],
                                            unit: unit.clone(),
                                            deadline: deadline.clone(),
                                            interim,
                                        });
                                    }
                                }
                            }
                        }
                    }
                    let tail_ms = &ms[mb[am_e_c]..mb[next_s_c]];
                    let subs = parse_detc_subunits(tail_ms, 0, &Code::S(0), false)?;
                    let base_partial = detc_partial_rx().is_match(tail_ms);
                    let phrases = detc_phrases(sent, &sb, &ms, &mb, am_e_c, next_s_c);
                    for (para, item, has_mok) in subs {
                        last_art_ctx = Some((li, code.clone(), cur_old, para, item.clone()));
                        targets.push(DetcTarget {
                            law_idx: li,
                            code: code.clone(),
                            old: cur_old,
                            para,
                            item,
                            partial: base_partial || has_mok,
                            phrases: phrases.clone(),
                            unit: unit.clone(),
                            deadline: deadline.clone(),
                            interim,
                        });
                    }
                    prev_cap = Some((li, am_e_c, code.clone()));
                }
            }
        } else {
            // 앞선 합헌 절에 나온 법률명을 기억해 뒤이은 `같은 법 제N조는 위헌` 절에 이어 준다 (#554).
            let sb = char_bytes(sent);
            let (ms, mb) = detc_mask(sent, &sb);
            for am in detc_art_rx().captures_iter(&ms) {
                let am_s_c = ci_of(&mb, am.get(0).unwrap().start());
                let (li_opt, old, name_end_c) =
                    detc_law_before(ck, &ms, &mb, am_s_c, acc.as_deref_mut());
                if let Some(li) = li_opt {
                    let between = &sent[sb[name_end_c]..sb[am_s_c]];
                    last_law = Some((li, old || detc_old_rx().is_match(between)));
                    sent_law_established = true;
                } else if last_law.is_some() {
                    let pre_lo = am_s_c.saturating_sub(24);
                    if detc_same_law_before(&ms[mb[pre_lo]..mb[am_s_c]]) {
                        sent_law_established = true;
                    }
                }
            }
        }
        out.push((ruling, targets));
        if ruling == "헌법불합치" {
            last_hbh = Some(out.len() - 1);
        }
    }
    Ok(out)
}

/// 이미 결함으로 낸 대상과 같은 대상인지 본다 (#24).
/// 중복 제거 표시는 검사를 통과해 결함을 낸 뒤에만 남긴다. 검사 전에 표시하면
/// 미래 시한·구판 문구 조건으로 건너뛴 대상 뒤의 같은 대상이 침묵으로 사라진다.
/// 항·호 대상을 낸 뒤의 조 전체 대상도 같은 조의 중복 결함이라 막는다.
fn already_emitted(
    emitted: &HashSet<(usize, Code, i64, Code)>,
    key: &(usize, Code, i64, Code),
) -> bool {
    if emitted.contains(key) {
        return true;
    }
    let whole = (key.0, key.1.clone(), 0, Code::S(0));
    if emitted.contains(&whole) {
        return true;
    }
    key.2 == 0 && key.3 == Code::S(0) && emitted.iter().any(|e| e.0 == key.0 && e.1 == key.1)
}

/// 한국어 조사 이/가 (#179 NB-2): 마지막 글자에 받침이 있으면 `이`, 없으면 `가`.
/// 조문 표기(`제2조`, `제2조 제1항`, `제2조 제1항 제1호`)의 끝 글자로 고른다.
fn ga_iga(word: &str) -> &'static str {
    match word.chars().last() {
        Some(c) if ('\u{ac00}'..='\u{d7a3}').contains(&c) => {
            if (c as u32 - 0xac00) % 28 != 0 {
                "이"
            } else {
                "가"
            }
        }
        _ => "가",
    }
}

pub(crate) fn detc_sub_gone(arts: &[&Art], para: i64, item: &Code) -> bool {
    if para == 0 && *item == Code::S(0) {
        return false;
    }
    let pcode = Code::S(para);
    let mut seen = false;
    for a in arts {
        let mut ps: Vec<&Para> = a.paras.iter().filter(|p| p.no == pcode).collect();
        if ps.is_empty() {
            if para != 0 && !a.paras.is_empty() && a.paras.iter().all(|p| p.no == Code::S(0)) {
                ps = a.paras.iter().collect();
            } else {
                continue;
            }
        }
        seen = true;
        for p in ps {
            if p.deleted {
                continue;
            }
            if *item == Code::S(0) {
                return false;
            }
            for it in &p.items {
                if it.no == *item && !it.deleted {
                    return false;
                }
            }
        }
    }
    // 항 번호 없이 호만 가리키는 주문인데 조문에 항 번호가 있어 검사할 항을 못 찾은 경우에는
    // 대상을 지웠다고 단정하지 않는다(기존처럼 검출 쪽으로 둔다) (#600)
    if para == 0 && !seen {
        return false;
    }
    true
}

/// 헌재결정례 XML 파일 하나를 읽은 결과 (#766). 읽지 못한 파일을 침묵으로 건너뛰지 않도록
/// `seen`(읽음)과 `skip`(건너뛴 까닭)을 구분해 돌려준다.
pub struct DetcFileOut {
    pub seen: bool,
    pub skip: Option<String>,
    pub faults: Vec<Obj>,
}

pub fn detc_file(ck: &Checker, f: &str, snapshot: &str) -> R<DetcFileOut> {
    // FIFO 등을 읽으면 무기한 멈출 수 있다: 일반 파일이 아니면 읽지 않는다.
    match std::fs::metadata(f) {
        Ok(m) if m.is_file() => {
            // #24 §5: 상한(`MAX_XML_INPUT_BYTES`)을 넘는 XML 은 통째로 읽지 않고
            // skip 으로 가시화한다 — 64 MiB 초과 입력은 봉투 캐시(#68)에도 못 들어간다.
            if m.len() > MAX_XML_INPUT_BYTES {
                return Ok(DetcFileOut {
                    seen: false,
                    skip: Some(format!(
                        "입력 크기 상한 초과: {} bytes > {MAX_XML_INPUT_BYTES} bytes",
                        m.len()
                    )),
                    faults: vec![],
                });
            }
        }
        Ok(_) => {
            return Ok(DetcFileOut {
                seen: false,
                skip: Some("일반 파일이 아님".into()),
                faults: vec![],
            })
        }
        Err(e) => {
            return Ok(DetcFileOut {
                seen: false,
                skip: Some(format!("읽기 실패: {e}")),
                faults: vec![],
            })
        }
    }
    let raw = match std::fs::read(f) {
        Ok(r) => r,
        Err(e) => {
            return Ok(DetcFileOut {
                seen: false,
                skip: Some(format!("읽기 실패: {e}")),
                faults: vec![],
            })
        }
    };
    detc_bytes_inner(ck, f, &raw, snapshot, None)
}

/// 결정례 바이트 + 비국소 `DetcWitness` 동시 추출 (`#388` Part 3).
/// 읽지 못한 까닭(`DetcFileOut::skip`)은 `detc_file` 과 같은 규칙으로 돌려준다 (#766).
pub fn detc_bytes_tracked(
    ck: &Checker,
    f: &str,
    raw: &[u8],
    snapshot: &str,
) -> R<(DetcFileOut, Option<DetcWitness>)> {
    let acc_cell = RefCell::new(DetcWitnessAcc::default());
    let mut acc_guard = acc_cell.borrow_mut();
    let out = detc_bytes_inner(ck, f, raw, snapshot, Some(&mut *acc_guard))?;
    drop(acc_guard);
    Ok((out, acc_cell.into_inner().finish()))
}

/// 결정례·판례 XML 에서 원하는 필드만 모아 이름별로 이어 붙인다.
///
/// 이름공간이 붙은 필드는 읽지 않는다. 같은 이름 필드가 중첩되면 바깥 텍스트가
/// 안쪽을 이미 포함하므로 안쪽을 다시 붙이지 않는다(본문 중복, #24).
/// 형제로 반복되는 같은 이름 필드는 차례대로 이어 붙인다.
fn collect_want_fields<'a>(root: roxmltree::Node, want: &[&'a str]) -> HashMap<&'a str, String> {
    let mut fields: HashMap<&str, String> = HashMap::new();
    for el in root.descendants().filter(|n| n.is_element()) {
        let tn = el.tag_name();
        if tn.namespace().is_some() {
            continue;
        }
        let Some(k) = want.iter().find(|w| **w == tn.name()) else {
            continue;
        };
        let mut anc = el.parent();
        let mut nested_same = false;
        while let Some(a) = anc {
            if a.is_element()
                && a.tag_name().namespace().is_none()
                && a.tag_name().name() == tn.name()
            {
                nested_same = true;
                break;
            }
            anc = a.parent();
        }
        if nested_same {
            continue;
        }
        // `<br/>` 등 자식 태그가 끼어 있어도 전체 후손 텍스트를 수집한다 (#554).
        let raw_t = detc_elem_text(el);
        let t = strip(&raw_t);
        if !t.is_empty() {
            let e = fields.entry(k).or_default();
            e.push_str(t);
            e.push('\n');
        }
    }
    fields
}

fn detc_bytes_inner(
    ck: &Checker,
    f: &str,
    raw: &[u8],
    snapshot: &str,
    mut acc: Option<&mut DetcWitnessAcc>,
) -> R<DetcFileOut> {
    const WANT: &[&str] = &["주문", "전문", "사건번호", "종국일자", "선고일자"];
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
    let text = match std::str::from_utf8(raw) {
        Ok(t) => t,
        Err(_) => {
            return Ok(DetcFileOut {
                seen: false,
                skip: Some("비UTF-8 파일".into()),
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
            return Ok(DetcFileOut {
                seen: false,
                skip: Some(format!("XML 파싱 실패: {e}")),
                faults: vec![],
            })
        }
    };
    let fields = collect_want_fields(doc.root_element(), WANT);
    let fget = |k: &str| fields.get(k).map(|s| s.as_str()).unwrap_or("");
    if strip(fget("주문")).is_empty() && strip(fget("전문")).is_empty() {
        // 주문·전문이 하나도 없으면 대조할 결정 내용이 없다. 엉뚱한 루트나
        // 이름공간 필드만 있는 파일을 `seen` 으로 세면 헌재 대조가 수행된
        // 것처럼 공허 통과한다 (INV-03, #24). unreadable 로 계상한다.
        return Ok(DetcFileOut {
            seen: false,
            skip: Some("주문·전문 없음".into()),
            faults: vec![],
        });
    }
    let jumun = detc_jumun_str(&fields);
    if jumun.is_empty() {
        return Ok(DetcFileOut {
            seen: true,
            skip: None,
            faults: vec![],
        });
    }
    let case = strip(if fget("사건번호").is_empty() {
        basename(f)
    } else {
        fget("사건번호")
    })
    .to_string();
    let decided = ymd(if fget("종국일자").is_empty() {
        fget("선고일자")
    } else {
        fget("종국일자")
    });
    let cases_set: HashSet<&str> = case_no_rx().find_iter(&case).map(|m| m.as_str()).collect();
    let mut emitted: HashSet<(usize, Code, i64, Code)> = HashSet::new();
    let mut out = vec![];
    for (ruling, targets) in detc_targets(&jumun, ck, acc.as_deref_mut())? {
        for t in targets {
            let l = &ck.laws[t.law_idx];
            let key = (t.law_idx, t.code.clone(), t.para, t.item.clone());
            if already_emitted(&emitted, &key) {
                continue;
            }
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
            let mut amended = arts
                .iter()
                .map(|a| a.amend.clone())
                .max()
                .unwrap_or_default();
            let base = &l.base_date;
            if !base.is_empty()
                && base.as_str() > amended.as_str()
                && clen(&decided) == 8
                && base.as_str() > decided.as_str()
            {
                amended = base.clone();
            }
            let mark = if !base.is_empty() && amended == *base {
                "전부개정·제정"
            } else {
                "개정 표지"
            };
            let after = clen(&decided) == 8 && !amended.is_empty() && amended > decided;
            let deadline = &t.deadline;
            let mut lab = artlabel(&t.code);
            if t.para != 0 {
                lab.push_str(&format!(" 제{}항", t.para));
            }
            if t.item != Code::S(0) {
                lab.push_str(&format!(" {}", itemlabel(&t.item)));
            }
            let extra = if t.old {
                " (구판 대상, 주문 문구가 현행 조에 있음)"
            } else if !present.is_empty() {
                " (일부 대상, 주문 문구가 현행 조에 있음)"
            } else {
                ""
            };
            let josa = ga_iga(&lab);
            let msg = if ruling == "위헌" {
                let note = if after {
                    format!("종국 {decided} 뒤 {mark} {amended}")
                } else if !decided.is_empty() {
                    format!("종국 {decided} 뒤 개정 표지 없음")
                } else {
                    "종국일자 없음, 결정 뒤 개정 여부 모름".to_string()
                };
                format!(
                    "헌재 {case} 위헌결정 대상 {lab}{josa} 현행 원문에 아직 있다 ({note}){extra}"
                )
            } else if deadline.is_empty() {
                // 시한이 없거나 시한 표기를 못 읽은 헌법불합치를 버리면 대상이
                // 침묵으로 사라진다 (#24). 미래 시한과 달리 경과 여부를 알 수
                // 없으므로 시한 미확인으로 드러내 사람이 확인하게 한다.
                let mut m = format!("헌재 {case} 헌법불합치, 개선입법 시한 미확인, {lab}{josa} 현행 원문에 있다{extra}");
                if after {
                    m += &format!(" (종국 {decided} 뒤 {mark} {amended})");
                }
                m
            } else if deadline.as_str() < snapshot {
                let mut m = format!("헌재 {case} 헌법불합치, 개선입법 시한 {deadline} 경과, {lab}{josa} 현행 원문에 있다{extra}");
                if after {
                    m += &format!(" (종국 {decided} 뒤 {mark} {amended})");
                }
                m
            } else {
                continue;
            };
            emitted.insert(key);
            let annotated = arts.iter().any(|a| {
                a.note_detc_cases
                    .iter()
                    .any(|c| cases_set.contains(c.as_str()))
            });
            let present_val = Value::Array(present.into_iter().map(Value::String).collect());
            out.push(obj(vec![
                ("grade", s("M")),
                (
                    "kind",
                    s(if after {
                        "unconstitutionalAmendedAfter"
                    } else {
                        "unconstitutionalInForce"
                    }),
                ),
                ("law", s(&l.id)),
                ("law_name", s(&l.name)),
                ("art", t.code.to_value()),
                ("case", s(&case)),
                ("ruling", s(ruling)),
                ("deadline", s(deadline)),
                ("decided", s(&decided)),
                ("amended", s(&amended)),
                ("old_version", Value::Bool(t.old)),
                ("partial", Value::Bool(t.partial)),
                ("phrases_present", present_val),
                ("interim", s(t.interim)),
                ("unit", s(&t.unit)),
                ("annotated", Value::Bool(annotated)),
                ("msg", s(&msg)),
            ]));
        }
    }
    Ok(DetcFileOut {
        seen: true,
        skip: None,
        faults: out,
    })
}

// ------------------------------------------------------------ 대법원 판례 위임입법 무효 대조 (M2-S3, verify#4)

/// 대법원 판례(`prec_file`) 1건이 전역 `Checker` 에서 조회한 비국소 증인.
/// 하위법령 판별에 쓰이는 `(id, name, base_date, kind, doc)` 전 축과 조문 골격·범위 키를 모두 바인딩해 과소 무효화를 차단한다.
/// `byname` 조회 결과 중 하위법령 판별·기준일에 영향을 주는 `(id, name, base_date, kind, doc)` 바인딩 튜플.
pub type PrecBynameHit = (String, String, String, String, Option<String>);

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PrecWitness {
    pub byname_probes: Vec<(String, Option<PrecBynameHit>)>,
    pub art_probes: Vec<(String, Code, Option<Vec<Art>>)>,
    pub range_probes: Vec<(String, Code, Code, Vec<Code>)>,
}

impl PrecWitness {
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
                    l.kind.clone(),
                    l.doc.clone(),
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
struct PrecWitnessAcc {
    byname_probes: BTreeMap<String, Option<PrecBynameHit>>,
    art_probes: BTreeMap<(String, Code), Option<Vec<Art>>>,
    range_probes: BTreeMap<(String, Code, Code), Vec<Code>>,
    ambiguous_dup_id: bool,
}

impl PrecWitnessAcc {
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
                    l.kind.clone(),
                    l.doc.clone(),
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
        self.range_probes
            .entry((lid.to_string(), lo.clone(), hi.clone()))
            .or_insert_with(|| mids.clone());
        mids
    }

    fn finish(self) -> Option<PrecWitness> {
        if self.ambiguous_dup_id {
            return None;
        }
        Some(PrecWitness {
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

/// 대법원 위임입법·명령·규칙·조례 심사 대상인 하위법령인지 판별한다 (`헌법`·`법률`·`조약` 제외).
fn is_subordinate_law(l: &Law) -> bool {
    if l.doc.as_deref() == Some("trty") {
        return false;
    }
    let k = l.kind.trim();
    if matches!(k, "헌법" | "법률" | "조약") {
        return false;
    }
    if matches!(l.doc.as_deref(), Some("admrul" | "ordin")) {
        return true;
    }
    if !k.is_empty()
        && [
            "대통령령",
            "총리령",
            "부령",
            "조례",
            "규칙",
            "훈령",
            "예규",
            "고시",
            "지침",
            "공고",
            "규정",
            "요령",
        ]
        .iter()
        .any(|w| k.contains(w))
    {
        return true;
    }
    let nm = norm(&l.name);
    if nm.is_empty()
        || nm == "헌법"
        || nm.ends_with("법")
        || nm.ends_with("법률")
        || nm.ends_with("조약")
        || nm.ends_with("협약")
        || nm.ends_with("협정")
    {
        return false;
    }
    [
        "시행령",
        "시행규칙",
        "규칙",
        "조례",
        "고시",
        "훈령",
        "예규",
        "규정",
        "지침",
        "요령",
        "세칙",
        "준칙",
        "령",
    ]
    .iter()
    .any(|suf| nm.ends_with(suf))
}

re_static!(prec_html_br_rx, r"(?i)<\s*/?\s*(?:br|p|div|li)\s*/?\s*>");
re_static!(
    prec_item_split_rx,
    r"(?m)(?:^|\n)\s*(\[\d+\]|\[[가-하]\]|\[[^\]]{0,80}(?:다수|반대|별개|소수|보충)\s*의견[^\]]*\]|【[^】]{0,80}(?:다수|반대|별개|소수|보충)\s*의견[^】]*】|\d+\.\s|[가-하]\.\s)|\.\s+(\d+\.\s|\[[가-하]\]\s*|[가-하]\.\s)"
);
re_static!(prec_minority_rx, r"(?:반대|별개|소수|보충)\s*의견");
re_static!(
    prec_minority_block_rx,
    r"(?:^\s*(?:\[[^\]]{0,80}(?:반대|별개|소수|보충)\s*의견[^\]]*\]|【[^】]{0,80}(?:반대|별개|소수|보충)\s*의견[^】]*】)|(?:반대|별개|소수|보충)\s*의견(?:의\s*요지)?(?:는|은)\s*다음과\s*같)"
);
re_static!(
    prec_majority_reset_rx,
    r"^\s*(?:\[\d+\]|\d+\.|\[[가-하]\]|[가-하]\.|\[\s*다수\s*의견[^\]]*\]|【\s*다수\s*의견[^】]*】|(?:그러나\s*|다만\s*|한편\s*)?다수\s*의견(?:은|이))"
);
re_static!(prec_date_dot_before_rx, r"(?:\d{4}|\d{4}\.\s*\d{1,2})\z");
re_static!(prec_date_lead_rx, r"^(?:\d{4}|\d{1,2})\.\s*\d{1,2}\.");

/// 항목 머리표 복귀인지 본다 (#98 validNB-1): '1. 29.'·'1999. 1.'처럼
/// 날짜로 시작하는 문장은 항목 머리표가 아니다.
fn prec_is_majority_reset(sent: &str) -> bool {
    if prec_date_lead_rx().is_match(sent.trim_start()) {
        return false;
    }
    prec_majority_reset_rx().is_match(sent)
}
re_static!(
    prec_neg_void_rx,
    r#"\([^()\n]{0,20}소극[^()\n]{0,20}\)|(?:무효|효력이\s*없)[^.?!;\n]{0,36}?(?:(?:\s|[,)'\"」』])|라고|라|로|다고|다)(?:볼|할|보기는?|단정할|인정할|판단할)\s*수(?:는|도)?\s*없|(?:무효|효력이\s*없)[^.?!;\n]{0,16}?보기(?:는|도)?\s*어렵|무효(?:가|는|라고는?|라는\s*것은|인\s*것은)\s*아니|(?:무효|효력이\s*없)(?:이다|다|라|라고|로|다고)?\s*할\s*것(?:은|이|도)\s*아니|효력이\s*없는\s*것(?:은|이|도)\s*아니|(?:무효|효력이\s*없)[^.?!;\n]{0,45}?(?:본|판단한|단정한|인정한|설시한|해석한|전제한)\s*(?:원심|제1심)|원심(?:은|이)[^.?!;\n]{0,80}?(?:무효|효력이\s*없)[^.?!;\n]{0,50}?(?:판단하|보았|단정하|인정하)(?:였으나|였고|였는바)|(?:무효|효력이\s*없)[^.?!;\n]{0,30}?설시한\s*것은\s*(?:부적절|잘못)|(?:무효|효력이\s*없)(?:이다|다|라고|라|로|하다고)?\s*주장(?:하나|하지만|은\s*이유\s*없|을\s*배척)|(?:처분|교부청구|압류|해고|파면|면직|징계)(?:은|는|이|가)\s*(?:모두\s*|각\s*)?무효임을\s*확인한다|(?:소를|청구를|청구는)\s*(?:모두\s*|각\s*)?(?:각하|기각)"#
);
re_static!(
    prec_basis_cue_rx,
    r"위임(?:입법)?|모법|상위법(?:령)?|법률유보|조세법률주의|죄형법정주의|(?:법률|법령)의?\s*근거|(?:법률|법령)에\s*(?:위반|위배|저촉)"
);
re_static!(
    prec_basis_violation_rx,
    r"일탈|벗어나|위반|위배|저촉|초과|반하|어긋나|위임(?:이|도)?\s*없|근거(?:가|도)?\s*없"
);
re_static!(prec_deleg_cue_rx, r"위임|일탈|벗어나");
re_static!(
    prec_headnote_pos_rx,
    r"(?:무효|효력이\s*없)[^()\n]{0,35}여부\s*\(\s*(?:일부\s*|한정\s*)?적극\s*\)"
);
re_static!(
    prec_basis_before_rx,
    r"(?:모법인|모법으로서|상위법령인|상위법인|상위규범인|근거법령인|근거규정인|위임근거인|수권법률인)\s*\z"
);
macro_rules! prec_adv_opt {
    () => {
        r"(?:(?:따로이|별도로|따로|별도)\s+)?"
    };
}
macro_rules! prec_go_myeo_conn_inner {
    () => { r"하고서는|하고서도|하고서|하고는|하고도|하고|하면서는|하면서도|하면서|하며" };
}
macro_rules! prec_go_myeo_conn {
    () => {
        concat!(r"(?:", prec_go_myeo_conn_inner!(), r")")
    };
}
macro_rules! prec_ha_conn {
    () => {
        concat!(r"(?:하여서|하여|해|", prec_go_myeo_conn_inner!(), r")")
    };
}
macro_rules! prec_deleg_conn {
    () => {
        concat!(
            r"(?:위임|수권|부여)(?:받아서|받아|받으면서는|받으면서도|받으면서|받으며|받고서는|받고서도|받고서|받고는|받고도|받고|",
            prec_ha_conn!(),
            r")"
        )
    };
}
macro_rules! prec_deleg_adnom {
    () => {
        r"(?:위임|수권|부여)(?:받은|된|한)"
    };
}
macro_rules! prec_adnom_head {
    () => {
        concat!(
            prec_adv_opt!(),
            r"(?:정한|정해진|정해놓은|규정한|규정된|예정한|허용한|마련한|마련된|설정한|설정된|본|둔|놓은|(?:정하여서|규정하여서|마련하여서|설정하여서|정하여|규정하여|마련하여|설정하여|정해|규정해|마련해|설정해)\s*",
            prec_adv_opt!(),
            r"(?:놓은|둔))"
        )
    };
}
macro_rules! prec_adnom_tail {
    () => {
        concat!(r"\s+(?:[^,.;() ]+\s+){0,6}?", prec_adnom_head!())
    };
}

re_static!(
    prec_basis_after_rx,
    concat!(
        r"^\s*(?:의\s*(?:위임|취지|규정|목적|한계|범위|정신)",
        r"|에\s*(?:위반|위배|저촉|반하|어긋나|따른|의한|비추어|비춰|따라|의하여|의해서|의해|",
        prec_deleg_conn!(),
        r"|",
        prec_deleg_adnom!(),
        r"|(?:근거|기초|입각|준거|의거|기반|바탕|토대|준)(?:한|",
        prec_ha_conn!(),
        r")|근거",
        r"|",
        prec_adnom_head!(),
        r"|(?:정|규정|마련|설정)",
        prec_go_myeo_conn!(),
        r"|(?:기초|바탕|근거|토대|기반|준거|의거)(?:을|를)\s*(?:두고서는|두고서도|두고서|두고는|두고도|두면서는|두면서도|두면서|두며|두고|두어|둔))",
        r"|(?:을|를)\s*(?:(?:(?:근거|기초|토대|준거|의거|전제)로|(?:기반|바탕|기준)으로)\s*(?:(?:한|삼은)(?:\s|$)|(?:(?:하여서|하여|해|하며|하면서는|하면서도|하면서|하고서는|하고서도|하고서|하고는|하고도|하고|삼아)\s+)?(?:[^,.;() ]+\s+){0,6}?",
        prec_adnom_head!(),
        r")|전제(?:한|",
        prec_ha_conn!(),
        r")|(?:근거|기초|토대|준거|기반|바탕|의거|기준|전제)삼은(?:\s|$)|(?:근거|기초|토대|준거|기반|바탕|의거|기준|전제)삼아\s*(?:한(?:\s|$)|(?:[^,.;() ]+\s+){0,6}?",
        prec_adnom_head!(),
        r"))",
        r"|(?:에서|이|가)\s*(?:",
        prec_adnom_head!(),
        r"|",
        prec_adv_opt!(),
        r"(?:",
        prec_deleg_conn!(),
        r"|",
        prec_deleg_adnom!(),
        r"|(?:정|규정|마련|설정)",
        prec_go_myeo_conn!(),
        r"))",
        r"|(?:으로|로)부터\s*(?:",
        prec_deleg_conn!(),
        r"|",
        prec_deleg_adnom!(),
        r"|위임|수권|부여))"
    )
);

re_static!(
    prec_target_subject_verb_rx,
    concat!(
        r"^\s*(?:(?:으로|로)부터\s*(?:(?:",
        prec_deleg_conn!(),
        r"|위임|수권|부여)(?:",
        prec_adnom_tail!(),
        r")?|",
        prec_deleg_adnom!(),
        r")",
        r"|(?:에서|이|가)\s*(?:",
        prec_adnom_head!(),
        r"|",
        prec_adv_opt!(),
        prec_deleg_adnom!(),
        r"|",
        prec_adv_opt!(),
        r"(?:",
        prec_deleg_conn!(),
        r"|(?:정|규정|마련|설정)",
        prec_go_myeo_conn!(),
        r")(?:",
        prec_adnom_tail!(),
        r")?)",
        r"|에\s*(?:(?:따른|의한|(?:근거|의거|기초|준거|기반|바탕|토대|입각|준)한|",
        prec_adv_opt!(),
        prec_deleg_adnom!(),
        r"|",
        prec_adnom_head!(),
        r")",
        r"|(?:의하여|의해서|의해|따라|비추어|비춰|",
        prec_deleg_conn!(),
        r"|(?:근거|의거|기초|준거|기반|바탕|토대|입각|준)",
        prec_ha_conn!(),
        r"|(?:정|규정|마련|설정)",
        prec_go_myeo_conn!(),
        r"|근거)",
        prec_adnom_tail!(),
        r"|(?:기초|바탕|근거|토대|기반|준거|의거)(?:을|를)\s*(?:(?:두고서는|두고서도|두고서|두고는|두고도|두면서는|두면서도|두면서|두며|두고|두어)",
        prec_adnom_tail!(),
        r"|둔))",
        r"|(?:을|를)\s*(?:(?:(?:근거|기초|토대|준거|의거|전제)로|(?:기반|바탕|기준)으로)\s*(?:한|삼은|(?:(?:하여서|하여|해|하며|하면서는|하면서도|하면서|하고서는|하고서도|하고서|하고는|하고도|하고|삼아)\s+)?(?:[^,.;() ]+\s+){0,6}?",
        prec_adnom_head!(),
        r")|(?:전제",
        prec_ha_conn!(),
        prec_adnom_tail!(),
        r")|전제한|(?:근거|기초|토대|준거|기반|바탕|의거|기준|전제)삼은|(?:근거|기초|토대|준거|기반|바탕|의거|기준|전제)삼아\s*(?:한|(?:[^,.;() ]+\s+){0,6}?",
        prec_adnom_head!(),
        r")))(?:\s+있는)?\s+"
    )
);

/// 대상 조문이 주어인 관형절인지 본다 (#98 validNB-1).
/// '제5조가 정한 한도는', '제5조가 정한 사항 중 제1항은',
/// '제5조가 정한 사항 중 한도에 관한 부분은', '제5조가 정한 신청인의 과세표준 산정에 관한 부분은'은
/// 관형절 머리 명사구가 주제·주격 조사(은/는/이/가)로 끝나 대상 주어이고,
/// 근거 조문('제3조가 위임한 범위를 벗어나', '제3조가 정한 한계를 일탈하여')은
/// 목적격(을/를) 뒤 서술어로 이어져 주제·주격 조사를 받지 않는다.
fn prec_is_target_subject_rel(tail: &str) -> bool {
    let Some(m) = prec_target_subject_verb_rx().find(tail) else {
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

fn prec_is_basis_after(tail: &str) -> bool {
    // #98 validNB-1: 대상 조문이 주어인 관형절('제5조가 정한 한도는 … 무효')은
    // 근거 조문('제3조가 위임한 범위를 벗어나')과 달리 배제하지 않는다.
    prec_basis_after_rx().is_match(tail) && !prec_is_target_subject_rel(tail)
}

fn prec_affirm_void_rx() -> &'static fancy_regex::Regex {
    static R: OnceLock<fancy_regex::Regex> = OnceLock::new();
    R.get_or_init(|| {
        frx(r"(?:무효(?:이다|다|라고\s*본다|라고\s*판단한다|라고\s*할\s*것이다|라\s*할\s*것이다|로\s*보아야\s*한다|라고\s*보아야\s*한다|(?:임을|를|라는\s*점을|라는\s*것을)\s*면할\s*수(?:는|도)?\s*없다|(?:임을|를|라고|라|라는\s*점을|라는\s*것을)\s*(?:부인|부정)할\s*수(?:는|도)?\s*없다|가\s*아니라고\s*(?:할|볼|보기|단정할|인정할|판단할)\s*수(?:는|도)?\s*없다|(?:라고|라|로|인\s*것으로)?\s*(?:하지|보지|인정하지|판단하지)\s*(?:아니할|않을)\s*수(?:는|도)?\s*없다|임을\s*확인한다|로\s*된다|가\s*된다|이고|이며|이면서|이어서|이므로|여서|라\s*할\s*것이므로|라고\s*할\s*것이므로|라\s*할\s*것이어서|인\s*(?:규정|조항)(?:이다|이므로|이어서|이라\s*할\s*것))|(?:그\s*|법규명령으로서의\s*|대외적\s*구속력\s*있는\s*)?효력이\s*없(?:다|다고\s*본다|다고\s*판단한다|다고\s*할\s*것이다|다고\s*보아야\s*한다|음을\s*면할\s*수(?:는|도)?\s*없다|(?:음을|다고)\s*(?:부인|부정)할\s*수(?:는|도)?\s*없다|다고\s*(?:하지|보지|인정하지|판단하지)\s*(?:아니할|않을)\s*수(?:는|도)?\s*없다|고|으며|이면서|이어서|으므로|어서))(?!\s*(?:고|라고|며|면서|는\s*(?:취지|주장|원심|전제)))")
    })
}

fn prec_double_neg_affirm_rx() -> &'static fancy_regex::Regex {
    static R: OnceLock<fancy_regex::Regex> = OnceLock::new();
    R.get_or_init(|| {
        frx(r"무효가\s*아니라고\s*(?:할|볼|보기|단정할|인정할|판단할)\s*수(?:는|도)?\s*없다(?!\s*(?:고|라고|며|면서|는\s*(?:취지|주장|원심|전제)))")
    })
}

fn prec_is_neg_void(sent: &str) -> bool {
    // #98 blk-2: 이중부정 긍정 판시가 한 문장에 두 절 이상 나올 수 있으므로
    // 첫 span만 보지 않고 전 span을 모아, 어느 부정 표지든 이중부정 span
    // 밖에 있으면 소극 판시로 본다 (INV-05 문맥 가림 방지).
    let dn_spans: Vec<(usize, usize)> = prec_double_neg_affirm_rx()
        .find_iter(sent)
        .filter_map(Result::ok)
        .map(|d| (d.start(), d.end()))
        .collect();
    prec_neg_void_rx().find_iter(sent).any(|m| {
        !dn_spans
            .iter()
            .any(|&(s, e)| m.start() >= s && m.end() <= e)
    })
}

fn prec_jumun_void_rx() -> &'static fancy_regex::Regex {
    static R: OnceLock<fancy_regex::Regex> = OnceLock::new();
    R.get_or_init(|| {
        frx(r"(?:무효임을\s*확인한다|무효이다|(?:재의결은\s*)?효력이\s*없다)(?!\s*(?:고|라고|며|면서))")
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrecSec {
    Jumun,
    Yoji,
    Pansi,
}

fn prec_clean_text(s: &str) -> String {
    prec_html_br_rx().replace_all(s, "\n").into_owned()
}

fn prec_split_sents(text: &str) -> Vec<String> {
    let cleaned = prec_clean_text(text);
    let mut blocks = Vec::new();
    let mut last = 0usize;
    for cap in prec_item_split_rx().captures_iter(&cleaned) {
        let m0 = cap.get(0).unwrap().start();
        let mk = cap.get(1).or_else(|| cap.get(2)).unwrap();
        let m1 = mk.start();
        // #98 validNB-1: 날짜('1999. 1. 29.')의 '1. '·'29. '을 항목 머리표로 오인해
        // 블록을 자르면 반대의견 블록 상태가 풀려 다수의견으로 뒤바뀐다.
        if mk
            .as_str()
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
            && prec_date_dot_before_rx().is_match(&cleaned[..m0])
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
        for s in detc_split_sents(blk) {
            let st = strip(s);
            if !st.is_empty() {
                out.push(st.to_string());
            }
        }
    }
    out
}

/// 다수의견 주어 표지('다수의견은/이', '다수 의견은/이').
const PREC_MAJORITY_SUBJECTS: [&str; 4] =
    ["다수의견은", "다수의견이", "다수 의견은", "다수 의견이"];

/// 소수의견 언급보다 앞선 절(문장 첫머리 또는 구두점 뒤)이 다수의견 주어로 시작하는지 본다.
/// '다수의견은 반대의견의 주장과 달리 …'는 다수의견 판시이고,
/// '다수의견과 달리 반대의견은 …'는 소수의견 판시다.
/// (#98 validNB-1)
fn prec_majority_subject_before(before: &str) -> bool {
    let mut heads = vec![before.trim_start()];
    for (i, c) in before.char_indices() {
        if matches!(c, ',' | ';' | '.') {
            heads.push(before[i + c.len_utf8()..].trim_start());
        }
    }
    heads.into_iter().any(|h| {
        let h = ["그러나 ", "다만 ", "한편 ", "그런데 ", "반면 "]
            .iter()
            .find_map(|p| h.strip_prefix(p))
            .unwrap_or(h);
        PREC_MAJORITY_SUBJECTS.iter().any(|p| h.starts_with(p))
    })
}

/// 소수의견 언급 뒤에 나온 다수의견 주어가 별도 절의 주어인지 본다.
/// '반대의견은 있지만 다수의견은 …', '… 보는 반면, 다수의견은 …'처럼
/// 절 경계(구두점·양보/전환 표지) 뒤에 다수의견 주어가 오면 다수의견 판시로 보고,
/// '반대의견은 다수의견이 …본 것과 달리 …'처럼 소수의견절 안에 인용된 언급은 아니다.
/// (#98 validNB-1)
fn prec_majority_subject_after_break(rest: &str) -> bool {
    let Some(pos) = PREC_MAJORITY_SUBJECTS
        .iter()
        .filter_map(|p| rest.find(p))
        .min()
    else {
        return false;
    };
    let head = &rest[..pos];
    [
        ",",
        ";",
        "지만",
        "으나",
        "하나",
        "어도",
        "반면",
        "한편",
        "그러나",
        "다만",
    ]
    .iter()
    .any(|b| head.contains(b))
}

/// 한 문장 안에 소수의견 언급과 다수의견 주어가 함께 있는 혼재 문장에서
/// 다수의견에 귀속되는 절만 꺼낸다 (#98 validNB-1 1문장 단위 귀속).
/// 반대절 무효 + 다수절 무효 문장에서 반대절 대상이 누수되는 것과
/// 다수절 유효 + 반대절 무효 문장에서 반대절 대상이 오탐되는 것을 막는다.
/// 소수·다수 표지가 한쪽에만 있으면 None.
fn prec_majority_clause(sent: &str) -> Option<String> {
    let m0 = prec_minority_rx().find(sent)?.start();
    let maj = PREC_MAJORITY_SUBJECTS
        .iter()
        .filter_map(|p| sent.find(p))
        .min()?;
    let (second, minority_first) = if m0 < maj { (maj, true) } else { (m0, false) };
    let before = &sent[..second];
    let mut boundary: Option<usize> = None;
    for (i, c) in before.char_indices() {
        if matches!(c, ',' | ';' | ':') {
            boundary = Some(i + c.len_utf8());
        }
    }
    for conn in [
        "하지만",
        "지만",
        "으나",
        "하나",
        "어도",
        "면서",
        "므로",
        "는데",
        "반면",
        "한편",
        "그러나",
        "다만",
        "하며",
        "며",
        "고",
    ] {
        if let Some(i) = before.rfind(conn) {
            let end = i + conn.len();
            if boundary.is_none_or(|b| end > b) {
                boundary = Some(end);
            }
        }
    }
    let span = if minority_first {
        let start = boundary.unwrap_or(maj);
        sent[start..].trim_start()
    } else {
        let end = boundary.unwrap_or_else(|| before.rfind(char::is_whitespace).unwrap_or(0));
        sent[..end].trim_end()
    };
    // '다수의견은 반대의견의 주장과 달리 …'처럼 다수의견 주어만 떼어낸 빈 조각은
    // 혼재 문장이 아니다 — 문장 전체를 기존 규칙대로 처리한다.
    if span.is_empty() || PREC_MAJORITY_SUBJECTS.iter().any(|p| span.trim() == *p) {
        None
    } else {
        Some(span.to_string())
    }
}

fn prec_is_minority_sent(sent: &str) -> bool {
    prec_minority_rx().find_iter(sent).any(|m| {
        let rest = sent[m.end()..].trim_start();
        // #98 validNB-1: 반대의견 언급이 다수의견 판시의 대조·부기·양보로 쓰인
        // 문장은 소수의견 문장으로 버리지 않는다 (INV-05 역방향 가림 방지).
        let contrast_or_appendix = [
            "있음",
            "이 있음",
            "있으나",
            "이 있으나",
            "있지만",
            "이 있지만",
            "은 있지만",
            "는 있지만",
            "은 있으나",
            "는 있으나",
            "은 있기는 하나",
            "는 있기는 하나",
            "은 있기는하나",
            "는 있기는하나",
            "은 있더라도",
            "는 있더라도",
            "은 있어도",
            "는 있어도",
            "과 달리",
            "와 달리",
            "과 다르게",
            "와 다르게",
        ]
        .iter()
        .any(|p| rest.starts_with(p));
        if contrast_or_appendix {
            return false;
        }
        // #98 validNB-1: 소수의견이 주어여도 다수의견 주어가 앞선 절이나 별도 절에
        // 놓이면 다수의견 판시로 본다 ('다수의견은 반대의견의 주장과 달리 …',
        // '반대의견은 있지만 다수의견은 …', '반대의견은 … 보는 반면, 다수의견은 …').
        // 소수의견절 안에 인용된 '다수의견이 …본 것과 달리 …'는 격리 유지.
        if prec_majority_subject_before(&sent[..m.start()]) {
            return false;
        }
        let minority_subject = [
            "은",
            "는",
            "에 따르면",
            "에 의하면",
            "의 요지",
            "의 주장",
            "에서는",
            "에서",
        ]
        .iter()
        .any(|p| rest.starts_with(p));
        if !minority_subject {
            let after = &sent[m.end()..];
            if PREC_MAJORITY_SUBJECTS.iter().any(|p| after.contains(p)) {
                return false;
            }
        }
        if minority_subject && prec_majority_subject_after_break(rest) {
            return false;
        }
        true
    })
}

fn prec_ruling_of(sent: &str, sec: PrecSec) -> Option<&'static str> {
    if prec_is_neg_void(sent) || prec_is_minority_sent(sent) {
        return None;
    }
    let has_basis = prec_basis_cue_rx().is_match(sent);
    let classify = || {
        if prec_deleg_cue_rx().is_match(sent) {
            "위임일탈무효"
        } else {
            "상위법위반무효"
        }
    };
    if has_basis && prec_headnote_pos_rx().is_match(sent) {
        return Some(classify());
    }
    match sec {
        PrecSec::Pansi => None,
        PrecSec::Yoji => {
            if has_basis
                && prec_basis_violation_rx().is_match(sent)
                && prec_affirm_void_rx().is_match(sent).unwrap_or(false)
            {
                Some(classify())
            } else {
                None
            }
        }
        PrecSec::Jumun => {
            if has_basis
                && prec_basis_violation_rx().is_match(sent)
                && prec_affirm_void_rx().is_match(sent).unwrap_or(false)
            {
                Some(classify())
            } else if prec_jumun_void_rx().is_match(sent).unwrap_or(false) {
                if prec_deleg_cue_rx().is_match(sent) {
                    Some("위임일탈무효")
                } else if prec_basis_violation_rx().is_match(sent) {
                    Some("상위법위반무효")
                } else {
                    Some("조례·규칙무효")
                }
            } else {
                None
            }
        }
    }
}

fn prec_same_sub_law_before(s: &str) -> bool {
    let t = s.trim_end();
    [
        "같은 영",
        "같은영",
        "같은 시행령",
        "같은시행령",
        "같은 규칙",
        "같은규칙",
        "같은 시행규칙",
        "같은시행규칙",
        "같은 조례",
        "같은조례",
        "같은 고시",
        "같은고시",
        "같은 훈령",
        "같은 예규",
        "같은 규정",
        "같은 지침",
        "동 시행령",
        "동시행령",
        "동 규칙",
        "동규칙",
        "동 시행규칙",
        "동 조례",
        "동조례",
        "동 고시",
        "동 규정",
        "위 시행령",
        "위 규칙",
        "위 시행규칙",
        "위 조례",
        "위 고시",
        "위 규정",
        "이 사건 시행령",
        "이 사건 규칙",
        "이 사건 시행규칙",
        "이 사건 조례",
        "이 사건 고시",
    ]
    .iter()
    .any(|suf| t.ends_with(suf))
}

/// '같은법시행령'·'같은 법 시행규칙'처럼 모법은 같고 하위법령 종류만 다른 지시어인지 본다
/// (#98 validNB-2, 92누12988). 직전 하위법령에 그대로 붙이는 carryover를 막고,
/// 모법 어간에 종류를 바꿔 붙여 풀거나 풀지 못하면 버린다.
fn prec_same_parent_sub_suffix(s: &str) -> Option<&'static str> {
    let t = s.trim_end();
    const RULE: &[&str] = &[
        "같은법시행규칙",
        "같은 법 시행규칙",
        "같은법 시행규칙",
        "같은 법률 시행규칙",
        "동법시행규칙",
        "동 법 시행규칙",
        "위 법 시행규칙",
        "이 법 시행규칙",
    ];
    const DECREE: &[&str] = &[
        "같은법시행령",
        "같은 법 시행령",
        "같은법 시행령",
        "같은 법률 시행령",
        "동법시행령",
        "동 법 시행령",
        "위 법 시행령",
        "이 법 시행령",
    ];
    if RULE.iter().any(|suf| t.ends_with(suf)) {
        return Some("시행규칙");
    }
    if DECREE.iter().any(|suf| t.ends_with(suf)) {
        return Some("시행령");
    }
    None
}

fn prec_resolve_same_parent(
    ck: &Checker,
    acc: Option<&mut PrecWitnessAcc>,
    last_li: usize,
    suffix: &str,
) -> Option<usize> {
    let nm = norm(&ck.laws[last_li].name);
    let stem = [
        "시행규칙",
        "시행령",
        "규칙",
        "조례",
        "고시",
        "훈령",
        "예규",
        "규정",
        "지침",
        "령",
    ]
    .iter()
    .find_map(|suf| nm.strip_suffix(suf))?;
    if stem.is_empty() {
        return None;
    }
    let cand = norm(&format!("{stem}{suffix}"));
    match acc {
        Some(a) => a.probe_byname(ck, &cand),
        None => ck.byname.get(&cand).copied(),
    }
}

fn prec_law_before(
    ck: &Checker,
    ms: &str,
    mb: &[usize],
    pos_c: usize,
    mut acc: Option<&mut PrecWitnessAcc>,
) -> (Option<usize>, bool, usize, usize) {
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
                let gu = detc_gu_rx().is_match(&head[..i]).unwrap_or(false);
                let start_c = base_c + head[..i].chars().count();
                return (Some(li), gu, start_c, name_end_c);
            }
        }
        return (None, false, pos_c, pos_c);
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
        let nm = norm(&head[st..]);
        if let Some(rest) = nm.strip_prefix('구') {
            if lookup(&nm).is_none() {
                if let Some(li) = lookup(rest) {
                    let start_c = base_c + head[..st].chars().count();
                    return (Some(li), true, start_c, name_end_c);
                }
            }
        }
        if let Some(li) = lookup(&nm) {
            let gu = detc_gu_rx().is_match(&head[..st]).unwrap_or(false);
            let start_c = base_c + head[..st].chars().count();
            return (Some(li), gu, start_c, name_end_c);
        }
    }
    (None, false, pos_c, pos_c)
}

struct PrecTarget {
    law_idx: usize,
    code: Code,
    old: bool,
    para: i64,
    item: Code,
    partial: bool,
    phrases: Vec<String>,
    unit: String,
}

fn prec_targets_in_section(
    text: &str,
    sec: PrecSec,
    ck: &Checker,
    mut acc: Option<&mut PrecWitnessAcc>,
) -> R<Vec<(&'static str, Vec<PrecTarget>)>> {
    let mut out = Vec::new();
    let mut last_sub_law: Option<(usize, bool)> = None;
    let mut in_minority = false;
    for mut sent in prec_split_sents(text) {
        if prec_is_majority_reset(&sent) && !prec_is_minority_sent(&sent) {
            in_minority = false;
            last_sub_law = None;
        }
        if prec_minority_block_rx().is_match(&sent) {
            in_minority = true;
            last_sub_law = None;
            continue;
        }
        if in_minority || prec_is_minority_sent(&sent) {
            continue;
        }
        // #98 validNB-1: 한 문장에 반대절과 다수절이 섞여 있으면 다수절만 처리한다.
        if let Some(maj) = prec_majority_clause(&sent) {
            sent = maj;
        }
        let Some(ruling) = prec_ruling_of(&sent, sec) else {
            let sb = char_bytes(&sent);
            let (ms, mb) = detc_mask(&sent, &sb);
            for am in detc_art_rx().captures_iter(&ms) {
                let am_s_c = ci_of(&mb, am.get(0).unwrap().start());
                let (li_opt, old, name_start_c, name_end_c) =
                    prec_law_before(ck, &ms, &mb, am_s_c, acc.as_deref_mut());
                if let Some(li) = li_opt {
                    let pre_lo = name_start_c.saturating_sub(16);
                    if is_subordinate_law(&ck.laws[li])
                        && !prec_basis_before_rx().is_match(&ms[mb[pre_lo]..mb[name_start_c]])
                    {
                        let between = &sent[sb[name_end_c]..sb[am_s_c]];
                        last_sub_law = Some((li, old || detc_old_rx().is_match(between)));
                    }
                }
            }
            continue;
        };

        let sb = char_bytes(&sent);
        let (ms, mb) = detc_mask(&sent, &sb);
        let ms_len_c = mb.len() - 1;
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
        let mut cur: Option<usize> = None;
        let mut cur_old = false;
        let mut last_art_ctx: Option<(usize, Code, bool, i64, Code)> = None;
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
                    let u_q_ms = &ms[mb[u0]..mb[qpos_c]];
                    if prec_is_basis_after(u_q_ms) {
                        last_art_ctx = None;
                        continue;
                    }
                    let subs = parse_detc_subunits(u_q_ms, prev_para, prev_item, true)?;
                    if !subs.is_empty() {
                        if let Some(sub_m) = detc_rel_head_rx().find(u_q_ms) {
                            if prec_is_basis_after(&u_q_ms[sub_m.end()..]) {
                                last_art_ctx = None;
                                continue;
                            }
                        }
                        let unit_full = strip(&sent[sb[u0]..sb[u1]]);
                        let unit: String = unit_full.chars().take(200).collect();
                        let base_partial = detc_partial_rx().is_match(&ms[mb[u0]..mb[u1]]);
                        let phrases = detc_phrases(&sent, &sb, &ms, &mb, u0, u1);
                        for (para, item, has_mok) in subs {
                            last_art_ctx =
                                Some((li, prev_code.clone(), prev_old, para, item.clone()));
                            let partial = base_partial || has_mok;
                            targets.push(PrecTarget {
                                law_idx: li,
                                code: prev_code.clone(),
                                old: prev_old,
                                para,
                                item,
                                partial,
                                phrases: phrases.clone(),
                                unit: unit.clone(),
                            });
                        }
                    }
                }
                continue;
            }
            let mut prev_cap: Option<(usize, usize, Code)> = None;
            for ci in 0..caps.len() {
                let (am_s_c, am_e_c, ref code) = caps[ci];
                let next_s_c = if ci + 1 < caps.len() {
                    caps[ci + 1].0
                } else {
                    u1
                };
                let (li_opt, old, name_start_c, name_end_c) =
                    prec_law_before(ck, &ms, &mb, am_s_c, acc.as_deref_mut());
                if let Some(li) = li_opt {
                    let pre_lo = name_start_c.saturating_sub(16);
                    let basis_prefix =
                        prec_basis_before_rx().is_match(&ms[mb[pre_lo]..mb[name_start_c]]);
                    if !is_subordinate_law(&ck.laws[li]) || basis_prefix {
                        cur = None;
                        last_art_ctx = None;
                        prev_cap = None;
                        continue;
                    }
                    let between = &sent[sb[name_end_c]..sb[am_s_c]];
                    cur = Some(li);
                    cur_old = old || detc_old_rx().is_match(between);
                    last_sub_law = Some((li, cur_old));
                } else {
                    let pre_lo = am_s_c.saturating_sub(24);
                    let pre_seg = &ms[mb[pre_lo]..mb[am_s_c]];
                    if let Some(suffix) = prec_same_parent_sub_suffix(pre_seg) {
                        // #98 validNB-2 (92누12988): '같은법시행령'은 직전 시행규칙에
                        // 붙이지 않는다. 모법 어간으로 풀어 찾고, 못 풀면 버린다.
                        let resolved = last_sub_law.and_then(|(lli, lold)| {
                            prec_resolve_same_parent(ck, acc.as_deref_mut(), lli, suffix)
                                .map(|li| (li, lold))
                        });
                        match resolved {
                            Some((li, lold)) if is_subordinate_law(&ck.laws[li]) => {
                                cur = Some(li);
                                cur_old =
                                    lold || detc_old_rx().is_match(&sent[sb[pre_lo]..sb[am_s_c]]);
                                last_sub_law = Some((li, cur_old));
                            }
                            _ => {
                                cur = None;
                                last_art_ctx = None;
                                prev_cap = None;
                                continue;
                            }
                        }
                    } else if let Some((lli, lold)) = last_sub_law {
                        if prec_same_sub_law_before(pre_seg) {
                            cur = Some(lli);
                            cur_old = lold || detc_old_rx().is_match(&sent[sb[pre_lo]..sb[am_s_c]]);
                        } else if detc_same_law_before(pre_seg) {
                            cur = None;
                            last_art_ctx = None;
                            prev_cap = None;
                            continue;
                        }
                    }
                }
                let Some(li) = cur else {
                    last_art_ctx = None;
                    prev_cap = None;
                    continue;
                };
                let add_lo = u0.max(am_s_c.saturating_sub(10));
                if detc_addenda_rx().is_match(&ms[mb[add_lo]..mb[am_s_c]]) {
                    last_art_ctx = None;
                    prev_cap = None;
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
                if prec_is_basis_after(&tail_ms[after_sub_start..]) {
                    last_art_ctx = None;
                    prev_cap = None;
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
                                targets.push(PrecTarget {
                                    law_idx: li,
                                    code: mc,
                                    old: cur_old,
                                    para: 0,
                                    item: Code::S(0),
                                    partial: false,
                                    phrases: vec![],
                                    unit: unit.clone(),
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
                    targets.push(PrecTarget {
                        law_idx: li,
                        code: code.clone(),
                        old: cur_old,
                        para,
                        item,
                        partial: base_partial || has_mok,
                        phrases: phrases.clone(),
                        unit: unit.clone(),
                    });
                }
                prev_cap = Some((li, am_e_c, code.clone()));
            }
        }
        if !targets.is_empty() {
            out.push((ruling, targets));
        }
    }
    Ok(out)
}

/// 대법원 판례 XML 파일 하나를 읽은 결과 (M2-S3, verify#4).
pub struct PrecFileOut {
    pub seen: bool,
    pub skip: Option<String>,
    pub faults: Vec<Obj>,
}

pub fn prec_file(ck: &Checker, f: &str) -> R<PrecFileOut> {
    match std::fs::metadata(f) {
        Ok(m) if m.is_file() => {
            // #24 §5: detc_file 과 동일한 입력 크기 상한 — 초과 XML 은 skip (#24 §5).
            if m.len() > MAX_XML_INPUT_BYTES {
                return Ok(PrecFileOut {
                    seen: false,
                    skip: Some(format!(
                        "입력 크기 상한 초과: {} bytes > {MAX_XML_INPUT_BYTES} bytes",
                        m.len()
                    )),
                    faults: vec![],
                });
            }
        }
        Ok(_) => {
            return Ok(PrecFileOut {
                seen: false,
                skip: Some("일반 파일이 아님".into()),
                faults: vec![],
            })
        }
        Err(e) => {
            return Ok(PrecFileOut {
                seen: false,
                skip: Some(format!("읽기 실패: {e}")),
                faults: vec![],
            })
        }
    }
    let raw = match std::fs::read(f) {
        Ok(r) => r,
        Err(e) => {
            return Ok(PrecFileOut {
                seen: false,
                skip: Some(format!("읽기 실패: {e}")),
                faults: vec![],
            })
        }
    };
    prec_bytes_inner(ck, f, &raw, None)
}

pub fn prec_bytes_tracked(
    ck: &Checker,
    f: &str,
    raw: &[u8],
) -> R<(PrecFileOut, Option<PrecWitness>)> {
    let acc_cell = RefCell::new(PrecWitnessAcc::default());
    let mut acc_guard = acc_cell.borrow_mut();
    let out = prec_bytes_inner(ck, f, raw, Some(&mut *acc_guard))?;
    drop(acc_guard);
    Ok((out, acc_cell.into_inner().finish()))
}

fn prec_bytes_inner(
    ck: &Checker,
    f: &str,
    raw: &[u8],
    mut acc: Option<&mut PrecWitnessAcc>,
) -> R<PrecFileOut> {
    const WANT: &[&str] = &[
        "주문",
        "판결요지",
        "판시사항",
        "판례내용",
        "전문",
        "사건번호",
        "선고일자",
        "종국일자",
        "법원명",
    ];
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
    let text = match std::str::from_utf8(raw) {
        Ok(t) => t,
        Err(_) => {
            return Ok(PrecFileOut {
                seen: false,
                skip: Some("비UTF-8 파일".into()),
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
            return Ok(PrecFileOut {
                seen: false,
                skip: Some(format!("XML 파싱 실패: {e}")),
                faults: vec![],
            })
        }
    };
    let fields = collect_want_fields(doc.root_element(), WANT);
    let fget = |k: &str| fields.get(k).map(|s| s.as_str()).unwrap_or("");
    let court = strip(fget("법원명"));
    if !court.is_empty() && !court.contains("대법원") {
        return Ok(PrecFileOut {
            seen: true,
            skip: None,
            faults: vec![],
        });
    }

    if ["주문", "판결요지", "판시사항", "전문", "판례내용"]
        .iter()
        .all(|k| strip(fget(k)).is_empty())
    {
        // 판결 내용 섹션이 하나도 없으면 대조할 것이 없다. 엉뚱한 루트나
        // 사건번호만 있는 파일을 `seen` 으로 세면 판례 대조가 수행된 것처럼
        // 공허 통과한다 (INV-03, #24). unreadable 로 계상한다.
        return Ok(PrecFileOut {
            seen: false,
            skip: Some("주문·판결요지·판시사항·전문·판례내용 없음".into()),
            faults: vec![],
        });
    }

    let jumun = if !strip(fget("주문")).is_empty() {
        fget("주문").to_string()
    } else {
        let full = if !strip(fget("전문")).is_empty() {
            fget("전문")
        } else {
            fget("판례내용")
        };
        detc_jumun_rx()
            .captures(full)
            .ok()
            .flatten()
            .and_then(|c| c.get(1))
            .map(|m| strip(m.as_str()).to_string())
            .unwrap_or_default()
    };
    let yoji = fget("판결요지");
    let pansi = fget("판시사항");
    if jumun.is_empty() && strip(yoji).is_empty() && strip(pansi).is_empty() {
        return Ok(PrecFileOut {
            seen: true,
            skip: None,
            faults: vec![],
        });
    }

    let case = strip(if fget("사건번호").is_empty() {
        basename(f)
    } else {
        fget("사건번호")
    })
    .to_string();
    let decided = ymd(if !fget("선고일자").is_empty() {
        fget("선고일자")
    } else {
        fget("종국일자")
    });

    let mut all_groups = Vec::new();
    if !jumun.is_empty() {
        all_groups.extend(prec_targets_in_section(
            &jumun,
            PrecSec::Jumun,
            ck,
            acc.as_deref_mut(),
        )?);
    }
    if !strip(yoji).is_empty() {
        all_groups.extend(prec_targets_in_section(
            yoji,
            PrecSec::Yoji,
            ck,
            acc.as_deref_mut(),
        )?);
    }
    if !strip(pansi).is_empty() {
        all_groups.extend(prec_targets_in_section(
            pansi,
            PrecSec::Pansi,
            ck,
            acc.as_deref_mut(),
        )?);
    }

    let mut emitted: HashSet<(usize, Code, i64, Code)> = HashSet::new();
    let mut out = Vec::new();
    for (ruling, targets) in all_groups {
        for t in targets {
            let l = &ck.laws[t.law_idx];
            let key = (t.law_idx, t.code.clone(), t.para, t.item.clone());
            if already_emitted(&emitted, &key) {
                continue;
            }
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
            let mut amended = arts
                .iter()
                .map(|a| a.amend.clone())
                .max()
                .unwrap_or_default();
            let base = &l.base_date;
            if !base.is_empty()
                && base.as_str() > amended.as_str()
                && clen(&decided) == 8
                && base.as_str() > decided.as_str()
            {
                amended = base.clone();
            }
            // #98 validNB-2 (막는 문제 ③): 선고 뒤 전부개정(base_date > 선고일)된
            // 법령의 같은 번호 조문은 판시 대상과 다른 내용일 수 있어 내지 않는다.
            // 선고 뒤 개정 표지가 있거나 선고일을 모르면, 판시 문구가 현행 조문에
            // 있거나 조문 제목이 판시 단위에 나올 때만 "아직 있다"고 낸다.
            let decided8 = clen(&decided) == 8;
            if decided8 && !base.is_empty() && base.as_str() > decided.as_str() {
                continue;
            }
            let amended_after =
                decided8 && !amended.is_empty() && amended.as_str() > decided.as_str();
            if (amended_after || !decided8) && present.is_empty() {
                let unit_key = phrase_key(&t.unit);
                let title_match = body
                    .split('(')
                    .nth(1)
                    .and_then(|rest| rest.split(')').next())
                    .map(|title| phrase_key(title))
                    .is_some_and(|title| title.chars().count() >= 2 && unit_key.contains(&title));
                if !title_match {
                    continue;
                }
            }
            let mark = if !base.is_empty() && amended == *base {
                "전부개정·제정"
            } else {
                "개정 표지"
            };
            let after = clen(&decided) == 8 && !amended.is_empty() && amended > decided;
            let mut lab = artlabel(&t.code);
            if t.para != 0 {
                lab.push_str(&format!(" 제{}항", t.para));
            }
            if t.item != Code::S(0) {
                lab.push_str(&format!(" {}", itemlabel(&t.item)));
            }
            let extra = if t.old {
                " (구판 대상, 판시 문구가 현행 조에 있음)"
            } else if !present.is_empty() {
                " (일부 대상, 판시 문구가 현행 조에 있음)"
            } else {
                ""
            };
            let note = if after {
                format!("선고 {decided} 뒤 {mark} {amended}")
            } else if !decided.is_empty() {
                format!("선고 {decided} 뒤 개정 표지 없음")
            } else {
                "선고일자 없음, 선고 뒤 개정 여부 모름".to_string()
            };
            let josa = ga_iga(&lab);
            let msg = format!(
                "대법원 {case} {ruling} 판시 대상 {lab}{josa} 현행 하위법령 원문에 아직 있다 ({note}){extra}"
            );
            emitted.insert(key);
            let present_val = Value::Array(present.into_iter().map(Value::String).collect());
            out.push(obj(vec![
                ("grade", s("M")),
                (
                    "kind",
                    s(if after {
                        "ultraViresAmendedAfter"
                    } else {
                        "ultraViresInForce"
                    }),
                ),
                ("law", s(&l.id)),
                ("law_name", s(&l.name)),
                ("art", t.code.to_value()),
                ("para", Value::Number(t.para.into())),
                ("item", t.item.to_value()),
                ("case", s(&case)),
                ("ruling", s(ruling)),
                ("decided", s(&decided)),
                ("amended", s(&amended)),
                ("old_version", Value::Bool(t.old)),
                ("partial", Value::Bool(t.partial)),
                ("phrases_present", present_val),
                ("unit", s(&t.unit)),
                ("msg", s(&msg)),
            ]));
        }
    }
    Ok(PrecFileOut {
        seen: true,
        skip: None,
        faults: out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_sent() {
        assert_eq!(
            add_sent_split("가다. 나다.시행하고,라"),
            vec!["가다", "나다", "", "라"]
        );
        assert_eq!(add_sent_split("a.b"), vec!["a.b"]);
    }
    #[test]
    fn ymd_cases() {
        assert_eq!(ymd("20050331\n"), "20050331");
        assert_eq!(ymd("2005. 3. 31."), "20050331");
        assert_eq!(ymd("120050331"), "");
    }

    /// #24: 종국일자 등에서 읽는 날짜는 달력에 있어야 하고, 전각 숫자는
    /// ASCII 로 정규화되며, 사건번호 같은 8자리 숫자를 날짜로 오인하지 않는다.
    #[test]
    fn issue_24_ymd_rejects_nonexistent_dates_and_normalizes_unicode_digits() {
        // 양성: 윤년·전각 숫자·무효 후보 뒤의 유효 날짜는 읽는다
        assert_eq!(ymd("20240229"), "20240229");
        assert_eq!(ymd("２０２４０２２９"), "20240229");
        assert_eq!(ymd("２０２４. ２. ２９."), "20240229");
        assert_eq!(ymd("사건 12345678 종국 20240601"), "20240601");
        assert_eq!(ymd("2026. 13. 40. / 2026. 6. 1."), "20260601");
        // 음성: 없는 날짜·사건번호만 있는 값·연도 앞자리 숫자는 날짜가 아니다
        assert_eq!(ymd("20261340"), "");
        assert_eq!(ymd("20260229"), "");
        assert_eq!(ymd("2026. 13. 40."), "");
        assert_eq!(ymd("사건 12345678"), "");
        assert_eq!(ymd("12026. 1. 1."), "");
        assert_eq!(ymd("2026. 1. 123"), "");
    }

    /// #24: 정확히 8자리인 십진 런만 날짜 후보이고(9자리 런의 앞 8자리가 유효
    /// 날짜여도 버린다), 서로 다른 형식의 유효 후보가 둘 이상이면 앞 위치가 이긴다.
    #[test]
    fn issue_24_ymd_run_length_boundary_and_candidate_position_order() {
        // 양성 대조: 정확히 8자리인 런과 혼합 형식의 앞 위치 후보를 읽는다
        assert_eq!(ymd("20240229"), "20240229");
        assert_eq!(ymd("2026. 5. 1 20240101"), "20260501");
        assert_eq!(ymd("20240101 2026. 5. 1"), "20240101");
        // 양성 대조(불완전 YYYY. M. 접두사 뒤 유효 점표기·8자리 날짜 보존):
        assert_eq!(ymd("2020. 5. 2024. 6. 1."), "20240601");
        assert_eq!(ymd("12020. 5. 2024. 6. 1."), "20240601");
        assert_eq!(ymd("2020. 5. 20240601"), "20240601");
        // 음성: 9자리 런 및 5자리 글루 연쇄는 날짜가 아니다
        assert_eq!(ymd("202402291"), "");
        assert_eq!(ymd("120240101"), "");
        assert_eq!(ymd("2026. 1. 12345. 6. 7."), "");
    }

    /// #24: 개정일 수집기(`last_amend_date`)도 `ymd()` 와 같은 달력 검증·양끝
    /// 글루 가드를 거치며, 전각 숫자 정규화는 그대로 유지한다.
    #[test]
    fn issue_24_last_amend_date_validates_calendar_and_rejects_glued_digits() {
        let amend = |text: &str| -> String {
            let art: ArtIn = serde_json::from_value(serde_json::json!({
                "code": 1000,
                "text": text
            }))
            .unwrap();
            last_amend_date(&art).unwrap()
        };
        // 양성: 윤년·전각 숫자·무효 후보 뒤의 유효 개정일은 읽는다
        assert_eq!(amend("제1조 <개정 2024. 2. 29.>"), "20240229");
        assert_eq!(amend("제1조 <개정 ２０２６. ２. １.>"), "20260201");
        assert_eq!(amend("제1조 <개정 2026. 13. 40., 2026. 6. 1.>"), "20260601");
        assert_eq!(
            amend("제1조 <개정 12026. 1. 1.> <개정 2025. 3. 1.>"),
            "20250301"
        );
        // 양성 대조: 오름차순·내림차순 모두 마지막 항목이 아니라 가장 늦은 날짜를 고른다
        assert_eq!(
            amend("제1조 <개정 2020. 1. 1.> <개정 2021. 5. 5.>"),
            "20210505"
        );
        assert_eq!(
            amend("제1조 <개정 2025. 8. 15.> <개정 2021. 3. 1.>"),
            "20250815"
        );
        assert_eq!(amend("제1조 <개정 2025. 8. 15., 2021. 3. 1.>"), "20250815");
        // 양성 대조: 불완전 YYYY. M. 접두사 뒤 유효 개정일도 삼키지 않고 읽는다
        assert_eq!(amend("제1조 <개정 2020. 5. 2024. 6. 1.>"), "20240601");
        // 음성: 없는 달력 날짜·앞자리 글루·뒷자리 글루는 개정일로 쓰지 않는다
        assert_eq!(amend("제1조 <개정 2026. 13. 40.>"), "");
        assert_eq!(amend("제1조 <개정 2026. 2. 29.>"), "");
        assert_eq!(amend("제1조 <개정 12026. 1. 1.>"), "");
        assert_eq!(amend("제1조 <개정 2026. 1. 123.>"), "");

        // 조문참고자료(`note_date`) 양성·음성·전각 정규화 대조:
        let amend_with_note = |text: &str, note_date: &str| -> String {
            let art: ArtIn = serde_json::from_value(serde_json::json!({
                "code": 1000,
                "text": text,
                "note_date": note_date
            }))
            .unwrap();
            last_amend_date(&art).unwrap()
        };
        assert_eq!(
            amend_with_note("제1조 <개정 2024. 6. 1.>", "20250815"),
            "20250815"
        );
        assert_eq!(
            amend_with_note("제1조 <개정 2025. 8. 15.>", "20210301"),
            "20250815"
        );
        assert_eq!(
            amend_with_note("제1조 <개정 2024. 6. 1.>", "２０１０0105"),
            "20240601"
        );
        assert_eq!(amend_with_note("제1조", "２０２４０２２９"), "20240229");
        assert_eq!(
            amend_with_note("제1조 <개정 2024. 6. 1.>", "20261340"),
            "20240601"
        );
        assert_eq!(
            amend_with_note("제1조 <개정 2024. 6. 1.>", "120260101"),
            "20240601"
        );
        assert_eq!(amend_with_note("제1조", "20260229"), "");
    }

    /// #24: 주문의 거대 항 번호가 작은 정수 변환에서 넘쳐 패닉하거나
    /// 감긴 값으로 실제 항과 비교되지 않는다.
    #[test]
    fn issue_24_huge_detc_para_number_saturates_instead_of_overflowing() {
        let subs = parse_detc_subunits("제99999999999999999999항", 0, &Code::S(0), false).unwrap();
        assert_eq!(subs, vec![(i64::MAX, Code::S(0), false)]);
        // 양성 대조: 보통 항 번호는 그대로 읽는다
        let subs = parse_detc_subunits("제3항", 0, &Code::S(0), false).unwrap();
        assert_eq!(subs, vec![(3, Code::S(0), false)]);
    }
    #[test]
    fn d8_tuple_and_digits_only_handle_unicode_decimals() {
        assert_eq!(digits_only("２０２６-０１-０５"), "20260105");
        assert_eq!(d8_tuple("２０２６０１０５"), Some((2026, 1, 5)));
        assert_eq!(d8_tuple("２０26"), None);
        // last_amend_date 연도 캡처도 ASCII 4자리로 정규화되어 전각 2010년이 2024년보다 크게 오비교되지 않아야 함
        let art: ArtIn = serde_json::from_value(serde_json::json!({
            "code": 1000,
            "text": "제1조 <개정 ２０１０. 1. 5., 2024. 1. 1.>"
        }))
        .unwrap();
        assert_eq!(last_amend_date(&art).unwrap(), "20240101");
    }
    #[test]
    fn detc_patterns_compile() {
        let m = detc_art_rx().captures("민법 제3조의2제1항").unwrap();
        assert_eq!(&m[1], "3");
        assert_eq!(m.get(2).unwrap().as_str(), "2");
        assert!(detc_rulings()
            .iter()
            .any(|(k, r)| *k == "위헌" && r.is_match("헌법에 위반된다.").unwrap()));
    }

    #[test]
    fn junyong_cycle_message_follows_real_edges_912() {
        // A -> B, A -> C, B -> A, C -> B (SCC {A,B,C}). 예전 DFS 순서는 A -> B -> C 처럼
        // B -> C 간선이 없는 짝을 보여 줄 수 있었다.
        let n = |l: &str, a: i64| (Some(l.to_string()), Code::S(a), Code::ZERO, Code::ZERO);
        let (a, b, c) = (n("L", 1), n("L", 2), n("L", 3));
        let mut g: IndexMap<Node, IndexSet<Node>> = IndexMap::new();
        g.entry(a.clone()).or_default().insert(b.clone());
        g.entry(a.clone()).or_default().insert(c.clone());
        g.entry(b.clone()).or_default().insert(a.clone());
        g.entry(c.clone()).or_default().insert(b.clone());
        let scc = vec![a.clone(), b.clone(), c.clone()];
        let scc_set: HashSet<&Node> = scc.iter().collect();
        let order = cycle_order(&a, &scc_set, &g);
        assert!(order.len() >= 3, "고리가 너무 짧다: {order:?}");
        assert_eq!(order.first(), Some(&a));
        assert_eq!(order.last(), Some(&a));
        for pair in order.windows(2) {
            assert!(
                g.get(&pair[0]).is_some_and(|vs| vs.contains(&pair[1])),
                "실제 간선이 없는 짝: {pair:?} (전체 {order:?})"
            );
        }
        // 제 고리 노드는 [rep, rep] 로 닫는다.
        let mut g2: IndexMap<Node, IndexSet<Node>> = IndexMap::new();
        g2.entry(a.clone()).or_default().insert(a.clone());
        let one = vec![a.clone()];
        let one_set: HashSet<&Node> = one.iter().collect();
        assert_eq!(cycle_order(&a, &one_set, &g2), vec![a.clone(), a.clone()]);
    }

    #[test]
    fn doc_unverifiable_covers_expanded_kdocs_categories() {
        let mk_law =
            |id: &str, doc: Option<&str>, doc_date: &str, old_version: bool, eff: &str| Law {
                id: id.into(),
                name: id.into(),
                context: false,
                leff: String::new(),
                have: HashSet::new(),
                annex_unsure: false,
                annex_known: true,
                arts: IndexMap::new(),
                add: None,
                signals: vec![],
                periods: vec![],
                expiries: vec![],
                base_date: String::new(),
                doc: doc.map(str::to_string),
                doc_date: doc_date.into(),
                reg_date: String::new(),
                old_version,
                eff_digits: eff.into(),
                kind: String::new(),
                mst: String::new(),
                effective_raw: String::new(),
                doc_date_raw: String::new(),
                prom_date: String::new(),
            };
        let ck = Checker::new(
            vec![
                mk_law("DST", None, "", false, "20260101"),
                mk_law("CGM1", Some("mojCgmExpc"), "20200101", false, ""),
                mk_law("ACR1", Some("acr"), "20250101", true, ""),
                mk_law("HIST1", Some("eflaw_history"), "20100101", true, ""),
                mk_law("ELAW1", Some("elaw"), "", false, ""),
                mk_law("DEL1", Some("delHst"), "", false, ""),
                mk_law("BYL1", Some("admbyl"), "", false, ""),
            ],
            String::new(),
        );
        let mut r = Obj::new();
        let w = Want {
            para: Code::S(0),
            item: Code::S(0),
            mok: Code::S(0),
        };
        r.insert("src".into(), Value::String("CGM1".into()));
        assert_eq!(
            ck.doc_unverifiable(&r, 0, &w).unwrap().as_deref(),
            Some("versionUnknown")
        );

        r.insert("src".into(), Value::String("ACR1".into()));
        assert_eq!(
            ck.doc_unverifiable(&r, 0, &w).unwrap().as_deref(),
            Some("oldVersion")
        );

        r.insert("src".into(), Value::String("HIST1".into()));
        assert_eq!(
            ck.doc_unverifiable(&r, 0, &w).unwrap().as_deref(),
            Some("oldVersion")
        );

        r.insert("src".into(), Value::String("ELAW1".into()));
        assert_eq!(
            ck.doc_unverifiable(&r, 0, &w).unwrap().as_deref(),
            Some("auxDoc")
        );

        r.insert("src".into(), Value::String("DEL1".into()));
        assert_eq!(
            ck.doc_unverifiable(&r, 0, &w).unwrap().as_deref(),
            Some("auxDoc")
        );

        r.insert("src".into(), Value::String("BYL1".into()));
        // #935: 별표 문서 자기 대상 인용은 bare 표시가 없어도 검증 불가다.
        r.insert("bare".into(), Value::Bool(false));
        assert_eq!(
            ck.doc_unverifiable(&r, 6, &w).unwrap().as_deref(),
            Some("bareArticle")
        );
        r.insert("bare".into(), Value::Bool(true));
        assert_eq!(
            ck.doc_unverifiable(&r, 0, &w).unwrap().as_deref(),
            Some("bareArticle")
        );
        r.insert("bare".into(), Value::String("false".into()));
        assert!(ck.doc_unverifiable(&r, 0, &w).is_err());
    }

    #[test]
    fn annex_fault_downgrades_to_m_when_annex_unsure() {
        let mk_law = |id: &str, unsure: bool| Law {
            id: id.into(),
            name: id.into(),
            context: false,
            leff: String::new(),
            have: HashSet::new(),
            annex_unsure: unsure,
            annex_known: true,
            arts: IndexMap::new(),
            add: None,
            signals: vec![],
            periods: vec![],
            expiries: vec![],
            base_date: String::new(),
            doc: None,
            doc_date: String::new(),
            reg_date: String::new(),
            old_version: false,
            eff_digits: String::new(),
            kind: String::new(),
            mst: String::new(),
            effective_raw: String::new(),
            doc_date_raw: String::new(),
            prom_date: String::new(),
        };
        let mut unknown = mk_law("ORD_UNKNOWN", false);
        unknown.annex_known = false;
        let ck = Checker::new(
            vec![
                mk_law("ORD_SURE", false),
                mk_law("ORD_UNSURE", true),
                unknown,
            ],
            String::new(),
        );
        let mk_ref = |lid: &str| {
            obj(vec![
                ("law", s(lid)),
                ("law_name", s(lid)),
                ("art", Value::from(1000)),
                ("para", Value::from(0)),
                ("item", Value::from(0)),
                ("kind", Value::from(1)),
                ("annex", Value::from(2000)),
                ("quote", s("별표 2")),
            ])
        };
        let f_sure = ck.annex_fault(&mk_ref("ORD_SURE")).unwrap().unwrap();
        assert_eq!(f_sure.get("grade").and_then(|v| v.as_str()), Some("A"));
        let f_unsure = ck.annex_fault(&mk_ref("ORD_UNSURE")).unwrap().unwrap();
        assert_eq!(f_unsure.get("grade").and_then(|v| v.as_str()), Some("M"));
        // #935: 별표 목록 자체가 없으면(annex_known=false) 등급 A로 단정하지 않는다.
        let f_unknown = ck.annex_fault(&mk_ref("ORD_UNKNOWN")).unwrap().unwrap();
        assert_eq!(f_unknown.get("grade").and_then(|v| v.as_str()), Some("M"));

        // #579: 하위법령 별표 위임(to: "대통령령")은 자기 법령의 별표 누락 결함이 아니다.
        let mut sub_ref = mk_ref("ORD_SURE");
        sub_ref.insert("to".into(), s("대통령령"));
        assert!(ck.annex_fault(&sub_ref).unwrap().is_none());
        // 건너뛰는 행은 나머지 칸이 없어도 오류가 아니다 (#766 리뷰).
        let bare_sub = obj(vec![("to", s("대통령령"))]);
        assert!(ck.annex_fault(&bare_sub).unwrap().is_none());
        // #139 NB-2 양성 대조: 위임 행에 정상 kind(1·2)가 명시돼도 그대로 건너뛴다.
        for kind in [1, 2] {
            let row = obj(vec![("to", s("대통령령")), ("kind", Value::from(kind))]);
            assert!(
                ck.annex_fault(&row).unwrap().is_none(),
                "to 위임 행 kind={kind} 는 건너뛰어야 한다"
            );
        }
        // #139 NB-2 음성 대조: 위임 행에 명시된 손상 kind 는 조기 반환으로 미검증
        // 통과하지 않고 명시 오류다.
        for kind in [
            Value::from(0),
            Value::from(3),
            Value::from(999),
            s("corrupt"),
            Value::Bool(true),
        ] {
            let row = obj(vec![("to", s("대통령령")), ("kind", kind.clone())]);
            assert!(
                ck.annex_fault(&row).is_err(),
                "to 위임 행 kind={kind} 는 명시 오류여야 한다"
            );
        }
        // 건너뛰지 않는 행은 칸 누락이 여전히 명시 오류다.
        let bare = obj(vec![("to", s(""))]);
        assert!(ck.annex_fault(&bare).is_err());

        // #24 양성 대조: kind 2(별지) 본번 있는 인용은 정상 결함 경로를 탄다.
        let mut form_ref = mk_ref("ORD_SURE");
        form_ref.insert("kind".into(), Value::from(2));
        form_ref.insert("annex".into(), Value::from(1000));
        let f_form = ck.annex_fault(&form_ref).unwrap().unwrap();
        assert!(
            f_form
                .get("msg")
                .and_then(|v| v.as_str())
                .is_some_and(|m| m.contains("별지 제1호서식")),
            "{f_form:?}"
        );
        // #24 음성 대조: kind 0·3·999 는 별지로 접히지 않고 명시 오류다.
        for kind in [0, 3, 999] {
            let mut bad = mk_ref("ORD_SURE");
            bad.insert("kind".into(), Value::from(kind));
            bad.insert("annex".into(), Value::from(1000));
            assert!(
                ck.annex_fault(&bad).is_err(),
                "kind={kind} 는 명시 오류여야 한다"
            );
        }
        // #24 음성 대조: 본번 0(0·가지번호만)은 목록에 같은 값이 있어도 해소로 통과하지 않고
        // 결함으로 남는다. 전체 검사를 죽이는 입력 오류는 아니다.
        let mut zero_law = mk_law("ORD_ZERO", false);
        zero_law.have.insert((Code::S(1), Code::S(0)));
        zero_law.have.insert((Code::S(2), Code::S(0)));
        zero_law.have.insert((Code::S(1), Code::S(5)));
        let ck_zero = Checker::new(vec![zero_law], String::new());
        for (kind, annex) in [(1, 0), (2, 0), (1, 5)] {
            let mut bad = mk_ref("ORD_ZERO");
            bad.insert("kind".into(), Value::from(kind));
            bad.insert("annex".into(), Value::from(annex));
            let f = ck_zero
                .annex_fault(&bad)
                .unwrap()
                .unwrap_or_else(|| panic!("kind={kind} annex={annex} 는 결함이어야 한다"));
            assert_eq!(
                f.get("kind").and_then(|v| v.as_str()),
                Some("danglingAnnex")
            );
        }

        // #139 NB-1 양성 대조: 정상 본번이 have 에 있으면 kind 1·2 모두 해소(Ok(None))된다.
        // 이 단언이 없으면 have 해소를 전면 무력화(main_zero=true)하거나 kind 2 해소만
        // 막는 변이가 시험을 통과한다 (리뷰 M5·M6 생존).
        let mut have_law = mk_law("ORD_HAVE", false);
        have_law.have.insert((Code::S(1), Code::S(1000)));
        have_law.have.insert((Code::S(2), Code::S(1000)));
        have_law.have.insert((Code::S(2), Code::S(2000)));
        let ck_have = Checker::new(vec![have_law], String::new());
        for (kind, annex) in [(1, 1000), (2, 1000), (2, 2000)] {
            let mut ok = mk_ref("ORD_HAVE");
            ok.insert("kind".into(), Value::from(kind));
            ok.insert("annex".into(), Value::from(annex));
            assert!(
                ck_have.annex_fault(&ok).unwrap().is_none(),
                "kind={kind} annex={annex} 는 have 해소로 통과해야 한다"
            );
        }
        // #139 NB-1 음성 대조: 같은 code 라도 kind 가 다르면 해소되지 않는다
        // (have 에는 (2, 2000)만 있고 (1, 2000)은 없다).
        let mut mismatch = mk_ref("ORD_HAVE");
        mismatch.insert("kind".into(), Value::from(1));
        mismatch.insert("annex".into(), Value::from(2000));
        let f_mismatch = ck_have.annex_fault(&mismatch).unwrap().unwrap();
        assert_eq!(
            f_mismatch.get("kind").and_then(|v| v.as_str()),
            Some("danglingAnnex")
        );

        // #139 NB-3 양성 대조: compact_law 는 정상 kind 1·2 목록을 적재하고, 상류가
        // 실제로 낼 수 있는 본번 0 code 도 적재 자체는 유지한다(해소 차단은 위 main_zero).
        let mk_compact = |annexes: Value| {
            let v = serde_json::json!({
                "id": "ORD_COMPACT", "name": "시험법", "articles": [],
                "annexes": annexes,
            });
            let l: LawIn = serde_json::from_value(v).expect("law in");
            compact_law(l, "20260101", false)
        };
        let compacted = mk_compact(serde_json::json!([
            {"kind": 1, "code": 1000},
            {"kind": 2, "code": 1000},
            {"kind": 1, "code": 0},
        ]))
        .expect("정상 kind 목록은 적재돼야 한다");
        assert!(compacted.have.contains(&(Code::S(1), Code::S(1000))));
        assert!(compacted.have.contains(&(Code::S(2), Code::S(1000))));
        assert!(compacted.have.contains(&(Code::S(1), Code::S(0))));
        // #139 NB-3 음성 대조: 목록 쪽 손상 kind 는 인용 쪽과 대칭으로 명시 오류다.
        for kind in [
            Value::from(0),
            Value::from(3),
            Value::from(999),
            s("corrupt"),
            Value::Bool(true),
        ] {
            assert!(
                mk_compact(serde_json::json!([{"kind": kind, "code": 1000}])).is_err(),
                "annexes kind={kind} 는 명시 오류여야 한다"
            );
        }
    }

    #[test]
    fn trty_gapped_articles_and_case_reg_date_m_grade_signal() {
        let mk_art = |deleted: bool| Art {
            deleted,
            aeff: String::new(),
            paras: vec![],
            amend: String::new(),
            body: String::new(),
            note_detc_cases: vec![],
        };
        let mut dst_arts = IndexMap::new();
        dst_arts.insert(Code::S(1000), vec![mk_art(false)]);
        let mut trty_gap_arts = IndexMap::new();
        trty_gap_arts.insert(Code::S(1000), vec![mk_art(false)]);
        trty_gap_arts.insert(Code::S(3000), vec![mk_art(false)]);
        let mut trty_ok_arts = IndexMap::new();
        trty_ok_arts.insert(Code::S(1000), vec![mk_art(false)]);
        trty_ok_arts.insert(Code::S(2000), vec![mk_art(false)]);

        let mk_law = |id: &str,
                      doc: Option<&str>,
                      doc_date: &str,
                      reg_date: &str,
                      eff: &str,
                      arts: IndexMap<Code, Vec<Art>>| Law {
            id: id.into(),
            name: id.into(),
            context: false,
            leff: String::new(),
            have: HashSet::new(),
            annex_unsure: false,
            annex_known: true,
            arts,
            add: None,
            signals: vec![],
            periods: vec![],
            expiries: vec![],
            base_date: String::new(),
            doc: doc.map(str::to_string),
            doc_date: doc_date.into(),
            reg_date: reg_date.into(),
            old_version: false,
            eff_digits: eff.into(),
            kind: String::new(),
            mst: String::new(),
            effective_raw: String::new(),
            doc_date_raw: String::new(),
            prom_date: String::new(),
        };
        let ck = Checker::new(
            vec![
                mk_law("DST", None, "", "", "20260101", dst_arts),
                mk_law(
                    "TRTY_GAP",
                    Some("trty"),
                    "20200101",
                    "",
                    "20200101",
                    trty_gap_arts,
                ),
                mk_law(
                    "TRTY_OK",
                    Some("trty"),
                    "20200101",
                    "",
                    "20200101",
                    trty_ok_arts,
                ),
                mk_law(
                    "CGM_AFTER",
                    Some("mojCgmExpc"),
                    "",
                    "20260301",
                    "",
                    IndexMap::new(),
                ),
                mk_law(
                    "CGM_BEFORE",
                    Some("mojCgmExpc"),
                    "",
                    "20250101",
                    "",
                    IndexMap::new(),
                ),
            ],
            String::new(),
        );

        let w = Want {
            para: Code::S(0),
            item: Code::S(0),
            mok: Code::S(0),
        };
        let mut r_trty = obj(vec![
            ("src", s("TRTY_GAP")),
            ("explicit", Value::Bool(true)),
        ]);
        assert_eq!(
            ck.doc_unverifiable(&r_trty, 1, &w).unwrap().as_deref(),
            Some("gappedArticles")
        );
        r_trty.insert("src".into(), s("TRTY_OK"));
        assert_eq!(ck.doc_unverifiable(&r_trty, 2, &w).unwrap(), None);

        let mk_case_ref = |src: &str| {
            obj(vec![
                ("src", s(src)),
                ("src_name", s(src)),
                ("src_art", Value::from(500_000_000)),
                ("src_para", Value::from(1)),
                ("src_item", Value::from(0)),
                ("dst", s("DST")),
                ("dst_name", s("DST")),
                ("dst_art", Value::from(9000)),
                ("dst_para", Value::from(0)),
                ("dst_item", Value::from(0)),
                ("quote", s("「DST」 제9조")),
            ])
        };
        let mut r_after = mk_case_ref("CGM_AFTER");
        let out_after = ck.check_ref(&mut r_after, false).unwrap();
        assert_eq!(
            r_after.get("status").and_then(|v| v.as_str()),
            Some("fault")
        );
        assert_eq!(
            r_after.get("status_note").and_then(|v| v.as_str()),
            Some("regDate")
        );
        let f = out_after.fault.expect("expected M-grade regDate fault");
        assert_eq!(f.get("grade").and_then(|v| v.as_str()), Some("M"));
        assert_eq!(f.get("doubt").and_then(|v| v.as_str()), Some("regDate"));

        let mut r_before = mk_case_ref("CGM_BEFORE");
        let out_before = ck.check_ref(&mut r_before, false).unwrap();
        assert_eq!(
            r_before.get("status").and_then(|v| v.as_str()),
            Some("unverifiable")
        );
        assert_eq!(
            r_before.get("status_note").and_then(|v| v.as_str()),
            Some("versionUnknown")
        );
        assert!(out_before.fault.is_none());
    }

    #[test]
    fn non_context_decree_not_shadowed_by_later_context_in_byname() {
        let mk_law = |id: &str, name: &str, context: bool| Law {
            id: id.into(),
            name: name.into(),
            context,
            leff: "20260101".into(),
            have: HashSet::new(),
            annex_unsure: false,
            annex_known: true,
            arts: IndexMap::new(),
            add: None,
            signals: vec![],
            periods: vec![],
            expiries: vec![],
            base_date: String::new(),
            doc: None,
            doc_date: String::new(),
            reg_date: String::new(),
            old_version: false,
            eff_digits: "20260101".into(),
            kind: String::new(),
            mst: String::new(),
            effective_raw: String::new(),
            doc_date_raw: String::new(),
            prom_date: String::new(),
        };
        let ck = Checker::new(
            vec![
                mk_law("DEC_RAW", "위임시험법 시행령", false),
                mk_law("DEC_CTX", "위임시험법 시행령", true),
            ],
            String::new(),
        );
        let d = obj(vec![
            ("to", s("대통령령")),
            ("law", s("ACT_RAW")),
            ("law_name", s("위임시험법")),
            ("art", Value::from(1000)),
            ("para", Value::from(0)),
            ("quote", s("대통령령으로 정한다")),
        ]);
        let fault = ck.deleg_fault(&d, |_, _, _| false).unwrap();
        assert!(
            fault.is_some(),
            "trailing context shadow must not suppress delegationUnreceived"
        );
        assert_eq!(
            fault.unwrap().get("kind").and_then(|v| v.as_str()),
            Some("delegationUnreceived")
        );
        // 대통령령 위임이 아닌 행은 나머지 칸이 없어도 건너뛴다 (#766 리뷰).
        let skipped = obj(vec![("to", s("부령"))]);
        assert!(ck.deleg_fault(&skipped, |_, _, _| false).unwrap().is_none());
        // 대통령령 위임 행은 칸 누락이 여전히 명시 오류다.
        let bare = obj(vec![("to", s("대통령령"))]);
        assert!(ck.deleg_fault(&bare, |_, _, _| false).is_err());
    }

    #[test]
    fn duplicate_law_names_are_recorded_only_for_same_contextness() {
        // #24: 같은 정규화 이름의 서로 다른 법령이 같은 성격으로 겹치면
        // 이름 조회는 나중 것이 차지한다. 그 충돌을 dup_names 에 남겨야
        // 위임·대안 해소가 침묵으로 나중 법령으로 가지 않는다.
        let mk_law = |id: &str, name: &str, context: bool| Law {
            id: id.into(),
            name: name.into(),
            context,
            leff: "20260101".into(),
            have: HashSet::new(),
            annex_unsure: false,
            annex_known: true,
            arts: IndexMap::new(),
            add: None,
            signals: vec![],
            periods: vec![],
            expiries: vec![],
            base_date: String::new(),
            doc: None,
            doc_date: String::new(),
            reg_date: String::new(),
            old_version: false,
            eff_digits: "20260101".into(),
            kind: String::new(),
            mst: String::new(),
            effective_raw: String::new(),
            doc_date_raw: String::new(),
            prom_date: String::new(),
        };
        // 양성: 실법령끼리 동명(띄어쓰기만 다름)이면 한 번만 기록하고
        // 이름 조회는 나중 법령을 가리킨다.
        let ck = Checker::new(
            vec![
                mk_law("L1", "가시험법", false),
                mk_law("L2", "가시험 법", false),
                mk_law("L3", "가시험법", false),
            ],
            String::new(),
        );
        assert_eq!(ck.dup_names.len(), 1, "{:?}", ck.dup_names);
        assert_eq!(ck.laws[ck.byname[&norm("가시험법")]].id, "L3");
        // 양성: 문맥 전용끼리 동명도 나중 것이 이기므로 기록한다.
        let ck = Checker::new(
            vec![
                mk_law("C1", "가시험법", true),
                mk_law("C2", "가시험법", true),
            ],
            String::new(),
        );
        assert_eq!(ck.dup_names.len(), 1, "{:?}", ck.dup_names);
        // 음성: 문맥 전용 뼈대와 실법령의 동명은 실법령이 이기는 의도된
        // 겹침이라 순서와 무관하게 기록하지 않는다.
        for laws in [
            vec![
                mk_law("L1", "가시험법", false),
                mk_law("C1", "가시험법", true),
            ],
            vec![
                mk_law("C1", "가시험법", true),
                mk_law("L1", "가시험법", false),
            ],
        ] {
            let ck = Checker::new(laws, String::new());
            assert!(ck.dup_names.is_empty(), "{:?}", ck.dup_names);
            assert_eq!(ck.laws[ck.byname[&norm("가시험법")]].id, "L1");
        }
        // 음성: 문맥 전용 둘 + 실법령 하나는 순서와 무관하게 세지 않는다.
        // 승자는 셋 다 실법령이라 실법령 간 충돌이 없는데, 보유자 비교
        // 방식은 문맥 전용 둘이 먼저 오는 순서에서만 1건으로 셌다 (INV-06).
        for laws in [
            vec![
                mk_law("C1", "가시험법", true),
                mk_law("C2", "가시험법", true),
                mk_law("L1", "가시험법", false),
            ],
            vec![
                mk_law("C1", "가시험법", true),
                mk_law("L1", "가시험법", false),
                mk_law("C2", "가시험법", true),
            ],
            vec![
                mk_law("L1", "가시험법", false),
                mk_law("C1", "가시험법", true),
                mk_law("C2", "가시험법", true),
            ],
        ] {
            let ck = Checker::new(laws, String::new());
            assert!(ck.dup_names.is_empty(), "{:?}", ck.dup_names);
            assert_eq!(ck.laws[ck.byname[&norm("가시험법")]].id, "L1");
        }
        // 음성: 같은 ID 중복은 dup_ids 몫이고 이름 충돌로 세지 않는다.
        let ck = Checker::new(
            vec![
                mk_law("L1", "가시험법", false),
                mk_law("L1", "가시험법", false),
            ],
            String::new(),
        );
        assert_eq!(ck.dup_ids.len(), 1);
        assert!(ck.dup_names.is_empty(), "{:?}", ck.dup_names);
    }

    #[test]
    fn check_ref_does_not_record_recv_when_target_missing_and_addendum_item_range() {
        // #559: 인용 불량(ok=false)일 때 deleg 수신 등록(recv)이 되지 않아야 함
        let mk_art = |body: &str| Art {
            deleted: false,
            aeff: String::new(),
            paras: vec![],
            amend: String::new(),
            body: body.into(),
            note_detc_cases: vec![],
        };
        let mut parent_arts = IndexMap::new();
        parent_arts.insert(Code::S(1000), vec![mk_art("대통령령이 정한다.")]);
        let mut dec_arts = IndexMap::new();
        dec_arts.insert(Code::S(1000), vec![mk_art("법 제99조에 따라 정한다.")]);
        let parent = Law {
            id: "P1".into(),
            name: "모법".into(),
            context: false,
            leff: "20260101".into(),
            have: HashSet::new(),
            annex_unsure: false,
            annex_known: true,
            arts: parent_arts,
            add: None,
            signals: vec![],
            periods: vec![],
            expiries: vec![],
            base_date: String::new(),
            doc: None,
            doc_date: String::new(),
            reg_date: String::new(),
            old_version: false,
            eff_digits: "20260101".into(),
            kind: String::new(),
            mst: String::new(),
            effective_raw: String::new(),
            doc_date_raw: String::new(),
            prom_date: String::new(),
        };
        let dec = Law {
            id: "D1".into(),
            name: "모법 시행령".into(),
            context: false,
            leff: "20260101".into(),
            have: HashSet::new(),
            annex_unsure: false,
            annex_known: true,
            arts: dec_arts,
            add: None,
            signals: vec![],
            periods: vec![],
            expiries: vec![],
            base_date: String::new(),
            doc: None,
            doc_date: String::new(),
            reg_date: String::new(),
            old_version: false,
            eff_digits: "20260101".into(),
            kind: String::new(),
            mst: String::new(),
            effective_raw: String::new(),
            doc_date_raw: String::new(),
            prom_date: String::new(),
        };
        let ck = Checker::new(vec![parent, dec], "20260101".into());
        let mut r = obj(vec![
            ("src", s("D1")),
            ("src_name", s("모법 시행령")),
            ("src_art", Value::from(1000)),
            ("src_para", Value::from(0)),
            ("src_item", Value::from(0)),
            ("dst", s("P1")),
            ("dst_name", s("모법")),
            ("dst_art", Value::from(99000)),
            ("dst_para", Value::from(0)),
            ("dst_item", Value::from(0)),
            ("quote", s("법 제99조")),
        ]);
        let res = ck.check_ref(&mut r, true).unwrap();
        assert!(!res.ok);
        assert!(
            res.recv.is_none(),
            "대상 조문이 없는 불량 인용은 deleg 수신(recv)으로 등록되면 안 됨 (#559)"
        );

        // #559: 부칙 절별 시행일 매칭 + 호·목 키 보존 + 범위 전개 + 타법 개정 배제
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "ADD1",
            "name": "부칙시험법",
            "effective": "20260101",
            "addendum_date": "20260101",
            "addendum": concat!(
                "제1조(시행일) 이 법은 2026년 1월 1일부터 시행한다. 다만, 제2조제1항제3호의 개정규정은 2026년 7월 1일부터 시행하고, 제4조부터 제6조까지의 개정규정은 2027년 1월 1일부터 시행한다.\n",
                "제2조(다른 법률의 개정) 「타법」 제10조의 개정규정은 2028년 1월 1일부터 시행한다."
            ),
            "articles": []
        })).unwrap();
        let law_add = compact_law(law_in, "20260101", false).unwrap();
        let add = law_add.add.expect("addendum parsed");
        assert!(
            add.dates
                .get(&(Code::S(2000), "1".into(), "3".into(), String::new()))
                .is_some_and(|s| s.contains("2026년 7월 1일")),
            "제2조제1항제3호 시행일(2026년 7월 1일)이 호 키로 보존되어야 함: {:?}",
            add.dates
        );
        assert!(
            add.dates
                .get(&(Code::S(5000), String::new(), String::new(), String::new()))
                .is_some_and(|s| s.contains("2027년 1월 1일")),
            "제4조~제6조 범위 중간 조문 제5조 시행일(2027년 1월 1일)이 전개되어야 함: {:?}",
            add.dates
        );
        assert!(
            !add.dates.keys().any(|(c, _, _, _)| *c == Code::S(10000)),
            "다른 법률의 개정(「타법」 제10조)은 자법 부칙 시행일 표에 혼입되면 안 됨: {:?}",
            add.dates
        );
    }

    /// #24: 헌법불합치 개선입법 시한은 점 표기만이 아니라 년월일·ISO 표기로도
    /// 쓰인다. 년월일 시한을 못 읽으면 시한 경과 뒤에도 결함이 침묵으로 사라지고,
    /// 달력에 없는 시한 날짜는 경과 판정에 그대로 들어가면 안 된다.
    #[test]
    fn issue_24_detc_deadline_korean_iso_forms_and_invalid_date() {
        // 양성: 표기 형식과 무관하게 같은 시한 날짜로 읽는다
        for (sent, want) in [
            ("2026. 12. 31.까지 개선입법을 하여야 한다", "20261231"),
            ("2026.12.31까지 개선입법을 하여야 한다", "20261231"),
            ("2026년 12월 31일까지 개선입법을 하여야 한다", "20261231"),
            (
                "2026년 12월 31일을 시한으로 개선입법을 하여야 한다",
                "20261231",
            ),
            ("2026-12-31까지 개선입법을 하여야 한다", "20261231"),
            ("2024년 2월 29일까지 개선입법을 하여야 한다", "20240229"),
            ("2026 년 12 월 31 일까지 개선입법을 하여야 한다", "20261231"),
            (
                "２０２６년 １２월 ３１일까지 개선입법을 하여야 한다",
                "20261231",
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), Some(want), "{sent}");
        }
        // 음성: 달력에 없는 날짜·시한 표지가 없는 날짜는 시한이 아니다
        for sent in [
            "2026. 13. 40.까지 개선입법을 하여야 한다",
            "2023년 2월 29일까지 개선입법을 하여야 한다",
            "2026년 12월 31일에 선고한다",
            "2026. 12. 31. 선고한다",
            "12026년 12월 31일까지 개선입법을 하여야 한다",
        ] {
            assert_eq!(detc_deadline_of(sent), None, "{sent}");
        }
        // 무효 시한 뒤에 유효한 시한이 이어지면 유효한 쪽을 쓴다
        assert_eq!(
            detc_deadline_of(
                "2026. 13. 40.까지가 아니라 2027년 1월 31일까지 개선입법을 하여야 한다"
            )
            .as_deref(),
            Some("20270131")
        );

        // 종단 대조: 년월일 시한이 지난 헌법불합치는 결함으로 나오고,
        // 아직 지나지 않은 시한은 결함이 아니며, 달력에 없는 시한은 시한 미확인으로 드러난다.
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "L24", "name": "시한시험법", "effective": "20200101",
            "articles": [{"code": 2000, "text": "제2조(시험) 시험을 한다.",
                "paras": [{"no": 1, "text": "① 시험을 한다.", "items": []}]}]
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let ck = Checker::new(vec![law], "20260101".into());
        let dir = std::env::temp_dir().join(format!("klaw_detc_24_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |name: &str, deadline_sent: &str| {
            let path = dir.join(name);
            let xml = format!(
                "<DetcService><사건번호>2024헌바24</사건번호><종국일자>20240601</종국일자>\
                 <주문><p>시한시험법 제2조는 헌법에 합치되지 아니한다. {deadline_sent}</p></주문></DetcService>"
            );
            std::fs::write(&path, xml).unwrap();
            detc_file(&ck, path.to_str().unwrap(), "20260101")
                .unwrap()
                .faults
        };
        let past = run("past.xml", "2025년 12월 31일까지 개선입법을 하여야 한다.");
        assert_eq!(past.len(), 1, "{past:?}");
        assert_eq!(past[0]["deadline"], "20251231");
        assert_eq!(past[0]["ruling"], "헌법불합치");
        assert!(run("future.xml", "2027년 12월 31일까지 개선입법을 하여야 한다.").is_empty());
        // 달력에 없는 시한은 못 읽은 시한이라 시한 미확인 결함으로 드러난다 (#24).
        let invalid = run("invalid.xml", "2025. 13. 40.까지 개선입법을 하여야 한다.");
        assert_eq!(invalid.len(), 1, "{invalid:?}");
        assert_eq!(invalid[0]["deadline"], "");

        // #140 NB-2: `까지의`·`까지에`·`까지인` 등 관형격·격조사 결합은 시한이 아니며,
        // 보조사 `까지는`·`까지도`·`까지만` 은 시한으로 인정한다.
        for (sent, want) in [
            ("2026년 12월 31일까지는 계속 적용한다", Some("20261231")),
            ("2026년 12월 31일까지도 효력을 가진다", Some("20261231")),
            ("2026년 12월 31일까지만 적용한다", Some("20261231")),
            ("2025년 12월 31일까지의 심판청구를 각하한다", None),
            ("2025년 12월 31일까지에 해당하는 과세분", None),
            ("2025년 12월 31일까지인 사업연도", None),
            ("2025년 12월 31일을 시한으로의 청구", None),
            (
                "2021년 12월 31일까지의 과세기간에 관하여 2027년 6월 30일까지 개선입법을 하여야 한다",
                Some("20270630"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "NB-2 경계 불일치: {sent}");
        }

        // #140 NB-1a: 괄호 연혁·따옴표 인용 및 선행 적용기간(`…부터 …까지`)이 실제 개선입법 시한을 가로채면 안 된다.
        let run_jumun = |name: &str, jumun: &str| {
            let path = dir.join(name);
            let xml = format!(
                "<DetcService><사건번호>2024헌바24</사건번호><종국일자>20240601</종국일자>\
                 <주문>{jumun}</주문></DetcService>"
            );
            std::fs::write(&path, xml).unwrap();
            detc_file(&ck, path.to_str().unwrap(), "20260101")
                .unwrap()
                .faults
        };
        // (i) 괄호 안 비범위 `까지` 연혁(`detc_mask` 전용 고정) + 후속 미래 시한 -> 미경과(0건)
        assert!(
            run_jumun(
                "paren_mask_future.xml",
                "<p>구 시한시험법(2021년 12월 31일까지 적용되는 것) 제2조는 헌법에 합치되지 아니한다. 위 법률조항은 2027년 6월 30일을 시한으로 개선입법이 이루어질 때까지 계속 적용한다.</p>"
            )
            .is_empty(),
            "괄호 안 연혁 날짜가 후속 미래 시한을 덮어쓰면 안 된다"
        );
        // (ii) 선행 맨몸 기간(`부터 … 까지` 년월일·ISO·점 표기) + 후속 미래/과거 시한 대조 (P1A·P1B·P1C)
        for (idx, rng_prefix) in [
            "2020년 1월 1일부터 2021년 12월 31일까지",
            "2020-01-01부터 2021-12-31까지",
            "2020. 1. 1.부터 2021. 12. 31.까지",
        ]
        .into_iter()
        .enumerate()
        {
            assert!(
                run_jumun(
                    &format!("range_future_{idx}.xml"),
                    &format!("<p>{rng_prefix} 과세기간에 적용되는 시한시험법 제2조는 헌법에 합치되지 아니한다. 위 법률조항은 2027년 6월 30일을 시한으로 입법자가 개정할 때까지 계속 적용한다.</p>")
                )
                .is_empty(),
                "선행 기간 종료일(20211231)이 미래 시한(20270630)을 가로채면 안 됨: {rng_prefix}"
            );
            let expired = run_jumun(
                &format!("range_past_{idx}.xml"),
                &format!("<p>{rng_prefix} 과세기간에 적용되는 시한시험법 제2조는 헌법에 합치되지 아니한다. 위 법률조항은 2025년 6월 30일을 시한으로 입법자가 개정할 때까지 계속 적용한다.</p>"),
            );
            assert_eq!(expired.len(), 1, "{rng_prefix}: {expired:?}");
            assert_eq!(
                expired[0]["deadline"], "20250630",
                "{rng_prefix}: {expired:?}"
            );
        }
        // 같은 문장 안에서도 명시적 시한(`시한으로`)이 앞선 일반 `까지` 구문보다 우선한다.
        let same_sent = run_jumun(
            "same_sent_explicit.xml",
            "<p>2021년 12월 31일까지 행하여진 처분에 관한 시한시험법 제2조는 헌법에 합치되지 아니하나 2025년 9월 30일을 시한으로 계속 적용한다.</p>",
        );
        assert_eq!(same_sent.len(), 1);
        assert_eq!(same_sent[0]["deadline"], "20250930");

        // #140 NB-1b: 무기한 헌법불합치 뒤 다른 주문 항 번호(`2.`)나 `각하`·`기각` 문장의 날짜가 귀속되면 안 된다 (P5).
        // 무기한 자체는 시한 미확인 결함 1건으로 드러나되 시한은 빈 값이어야 한다 (#24).
        for (name, jumun) in [
            (
                "item2_dismiss.xml",
                "<p>1. 시한시험법 제2조는 헌법에 합치되지 아니한다.</p><p>2. 청구인이 2025년 12월 31일까지 제기한 심판청구를 각하한다.</p>",
            ),
            (
                "unnumbered_reject.xml",
                "<p>시한시험법 제2조는 헌법에 합치되지 아니한다.</p><p>청구인이 2025년 12월 31일까지 한 나머지 심판청구를 기각한다.</p>",
            ),
        ] {
            let f = run_jumun(name, jumun);
            assert_eq!(f.len(), 1, "{name}: {f:?}");
            assert_eq!(f[0]["deadline"], "", "{name}: {f:?}");
        }
        // 양성 대조(P3): 같은 1항 안의 후속 시한 문장은 정상 결합되고 뒤이은 2항 기각은 영향을 주지 않는다.
        let p3_ok = run_jumun(
            "item1_carry_then_item2.xml",
            "<p>1. 시한시험법 제2조는 헌법에 합치되지 아니한다. 위 법률조항은 2025년 12월 31일을 시한으로 입법자가 개정할 때까지 계속 적용한다.</p><p>2. 청구인의 나머지 심판청구를 기각한다.</p>",
        );
        assert_eq!(p3_ok.len(), 1);
        assert_eq!(p3_ok[0]["deadline"], "20251231");
        assert_eq!(p3_ok[0]["interim"], "계속적용");

        // #160 BLK-1: 개정·계속 적용의 과거·연혁 서술(`개정된`·`적용되던`)은 명시적
        // 시한 동작이 아니며, 뒤의 `시한으로` 시한이 앞선 연혁 날짜보다 우선한다.
        for (sent, want) in [
            (
                "2021년 12월 31일까지 개정된 시한시험법 제2조는 헌법에 합치되지 아니하나 2027년 6월 30일을 시한으로 계속 적용한다",
                Some("20270630"),
            ),
            (
                "2020년 1월 1일부터 2021년 12월 31일까지 계속 적용되던 시한시험법 제2조는 헌법에 합치되지 아니하나 2027년 6월 30일을 시한으로 계속 적용한다",
                Some("20270630"),
            ),
            ("2021년 12월 31일까지 개정된 시한시험법 제2조", None),
            (
                "2020년 1월 1일부터 2021년 12월 31일까지 계속 적용되던 시한시험법 제2조",
                None,
            ),
            // 양성 대조: 지시형 개정·계속 적용은 여전히 명시적 시한이다.
            (
                "2027년 6월 30일까지 개정하여야 한다",
                Some("20270630"),
            ),
            (
                "2027년 6월 30일까지 계속 적용한다",
                Some("20270630"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "BLK-1: {sent}");
        }
        assert!(
            run_jumun(
                "history_then_future.xml",
                "<p>2021년 12월 31일까지 개정된 시한시험법 제2조는 헌법에 합치되지 아니한다. 위 법률조항은 2027년 6월 30일을 시한으로 계속 적용한다.</p>"
            )
            .is_empty(),
            "연혁 날짜(20211231)가 미래 시한(20270630)을 가로채면 안 된다"
        );
        let hist_expired = run_jumun(
            "history_then_past.xml",
            "<p>2021년 12월 31일까지 개정된 시한시험법 제2조는 헌법에 합치되지 아니하나 2025년 6월 30일을 시한으로 계속 적용한다.</p>",
        );
        assert_eq!(hist_expired.len(), 1, "{hist_expired:?}");
        assert_eq!(hist_expired[0]["deadline"], "20250630");

        // #160 BLK-2: 잠정 효력 유지(`효력을 유지`·`효력을 가진다`·`잠정 적용`) 종료일은
        // `선고일부터`·날짜 범위 시작이 있어도 시한이다.
        for (sent, want) in [
            (
                "위 법률조항은 선고일부터 2027년 12월 31일까지 효력을 유지한다",
                Some("20271231"),
            ),
            (
                "2024년 1월 1일부터 2027년 12월 31일까지 효력을 가진다",
                Some("20271231"),
            ),
            (
                "위 법률조항은 선고일부터 2027년 12월 31일까지 잠정 적용한다",
                Some("20271231"),
            ),
            // 음성 대조: 효력 서술 없는 선행 적용기간 종료일은 여전히 시한이 아니다.
            (
                "2020년 1월 1일부터 2021년 12월 31일까지 과세기간에 적용되는 시한시험법 제2조",
                None,
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "BLK-2: {sent}");
        }
        let interim_expired = run_jumun(
            "interim_validity_expired.xml",
            "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 위 법률조항은 선고일부터 2025년 12월 31일까지 효력을 유지한다.</p>",
        );
        assert_eq!(interim_expired.len(), 1, "{interim_expired:?}");
        assert_eq!(interim_expired[0]["deadline"], "20251231");
        assert!(
            run_jumun(
                "interim_validity_future.xml",
                "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 위 법률조항은 선고일부터 2027년 12월 31일까지 효력을 유지한다.</p>"
            )
            .is_empty(),
            "미래 잠정 효력 종료일은 결함이 아니다"
        );

        // #160 NB-1: `가.`/`나.`·`(1)`/`(2)` 주문 항도 숫자 항처럼 시한 폴백 연결을 끊는다.
        // 무기한 자체는 시한 미확인 결함 1건으로 드러나되 시한은 빈 값이어야 한다 (#24).
        for (name, jumun) in [
            (
                "mok_item_contamination.xml",
                "<p>가. 시한시험법 제2조는 헌법에 합치되지 아니한다.</p><p>나. 시한시험법 제2조는 2025년 12월 31일까지 적용되는 범위에서 헌법에 위반되지 아니한다.</p>",
            ),
            (
                "paren_item_contamination.xml",
                "<p>(1) 시한시험법 제2조는 헌법에 합치되지 아니한다.</p><p>(2) 청구인이 2025년 12월 31일까지 제기한 심판청구를 각하한다.</p>",
            ),
        ] {
            let f = run_jumun(name, jumun);
            assert_eq!(f.len(), 1, "{name}: {f:?}");
            assert_eq!(f[0]["deadline"], "", "{name}: {f:?}");
        }

        // #160 NB-2: 괄호 연혁 마스킹을 단위 수준에서 고정한다(`detc_mask` 우회 시 실패).
        assert_eq!(
            detc_deadline_of(
                "구 시한시험법(2021년 12월 31일까지 적용되는 것) 제2조는 헌법에 합치되지 아니하나 2027년 6월 30일을 시한으로 계속 적용한다"
            )
            .as_deref(),
            Some("20270630")
        );
        assert_eq!(
            detc_deadline_of("구 시한시험법(2021년 12월 31일까지 적용되는 것) 제2조"),
            None
        );
        // 괄호 안 명시 시한은 연혁 가드가 아니라 마스킹으로만 걸러진다:
        // 마스킹을 우회하면 괄호 안 `시한으로`(순위 3)가 바깥 시한을 이긴다.
        assert_eq!(
            detc_deadline_of(
                "시한시험법(2025년 6월 30일을 시한으로 개선입법을 하여야 하는 것) 제2조는 헌법에 합치되지 아니하나 2027년 12월 31일까지 계속 적용한다"
            )
            .as_deref(),
            Some("20271231")
        );
        assert_eq!(
            detc_deadline_of(
                "구 시한시험법(2025년 6월 30일을 시한으로 개선입법을 하여야 하는 것) 제2조"
            ),
            None
        );

        // #160 NB-3: 계사·양보 보조사 결합(`까지이다`·`까지라도`·`시한으로는`)도 시한이다.
        for (sent, want) in [
            ("개선입법 시한은 2027년 12월 31일까지이다", Some("20271231")),
            (
                "2027년 12월 31일까지라도 개선입법을 하여야 한다",
                Some("20271231"),
            ),
            (
                "2027년 12월 31일을 시한으로는 계속 적용한다",
                Some("20271231"),
            ),
            // 음성 대조: 관형격 결합은 여전히 시한이 아니다.
            ("2027년 12월 31일까지인 사업연도", None),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "NB-3: {sent}");
        }

        // #160 NB-4: 동작 서술이 먼 실제 시한과, 사이에 말이 낀 적용기간 연혁도 가로채지 않는다.
        assert_eq!(
            detc_deadline_of(
                "2021년 12월 31일까지 행하여진 처분에 관한 시한시험법 제2조는 헌법에 합치되지 아니하나 2027년 6월 30일까지 국회는 관련 법률의 정비를 위하여 필요한 조치를 취하여 개선입법을 하여야 한다"
            )
            .as_deref(),
            Some("20270630")
        );
        assert_eq!(
            detc_deadline_of(
                "2020년 1월 1일부터 시행되어 2021년 12월 31일까지 적용되는 시한시험법 제2조는 헌법에 합치되지 아니하나 2027년 6월 30일을 시한으로 계속 적용한다"
            )
            .as_deref(),
            Some("20270630")
        );

        // #160 NB-3 잔여: 괄호 안 단독 명시 시한은 구제하고, 종전 결정 인용 괄호와
        // 서술이 섞인 연혁 괄호는 구제하지 않는다.
        for (sent, want) in [
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            (
                "종전 결정(2021년 12월 31일을 시한으로)과 달리 위 법률조항은 2027년 6월 30일을 시한으로 계속 적용한다",
                Some("20270630"),
            ),
            ("시한시험법(2021년 12월 31일을 시한으로 개정된 것) 제2조", None),
            // #160 NB-4 잔여: 범위 시작·종료일 사이 개입어가 있어도 적용기간 종료일이다.
            (
                "2020년 1월 1일부터 시행되어 2021년 12월 31일까지 과세기간에 관한 시한시험법 제2조",
                None,
            ),
            (
                "2020년 1월 1일부터 시행되어 2021년 12월 31일까지 과세기간에 관한 시한시험법 제2조는 헌법에 합치되지 아니하나 2027년 6월 30일을 시한으로 계속 적용한다",
                Some("20270630"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "NB-3/4 잔여: {sent}");
        }

        // #160 재검증 BLK-1: 괄호 구제는 위치·맥락에 민감해야 한다. 연혁 꼬리·
        // 따옴표 인용·종전 결정 맥락의 괄호는 구제하지 않고, 구제 후보는
        // 마스킹되지 않은 실제 `시한으로`를 앞뒤 위치와 무관하게 이기지 못한다.
        for (sent, want) in [
            // 음성: 연혁 꼬리
            (
                "구 시한시험법은 (2021년 12월 31일을 시한으로) 개정되었다",
                None,
            ),
            (
                "구법은 (2021년 12월 31일을 시한으로) 계속 적용되던 법률이다",
                None,
            ),
            (
                "구법은 (2021년 12월 31일을 시한으로) 계속 적용하라고 하였다",
                None,
            ),
            // 음성: 따옴표 인용 안 괄호
            (
                "종전 결정은 ‘(2021년 12월 31일을 시한으로) 계속 적용한다’고 하였다",
                None,
            ),
            // 실제 시한이 뒤에 있는 경우와 앞에 있는 경우 모두 실제 시한이 이긴다.
            (
                "구법은 (2021년 12월 31일을 시한으로) 개정되었으나 위 법률조항은 2027년 6월 30일을 시한으로 계속 적용한다",
                Some("20270630"),
            ),
            (
                "위 법률조항은 2027년 6월 30일을 시한으로 계속 적용한다 (2021년 12월 31일을 시한으로)",
                Some("20270630"),
            ),
            (
                "위 법률조항은 ‘(2021년 12월 31일을 시한으로) 계속 적용한다’고 한 종전 결정과 달리 2027년 6월 30일을 시한으로 계속 적용한다",
                Some("20270630"),
            ),
            // 양성 대조: 지시형 꼬리의 단독 괄호 시한은 여전히 구제한다.
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 효력을 유지한다",
                Some("20271231"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "재검증 BLK-1: {sent}");
        }
        // 종단: 판결 문장 안 연혁 괄호와, 무기한 불합치와 미래 시한 문장 사이
        // carry 문장의 연혁 괄호가 미래 시한을 가려 거짓 경과 결함을 만들면 안 된다.
        assert!(
            run_jumun(
                "paren_history_ruling.xml",
                "<p>구 시한시험법은 (2021년 12월 31일을 시한으로) 개정되었으나 시한시험법 제2조는 헌법에 합치되지 아니한다. 위 법률조항은 2027년 6월 30일을 시한으로 계속 적용한다.</p>"
            )
            .is_empty(),
            "판결 문장의 연혁 괄호(20211231)가 미래 시한(20270630)을 가리면 안 된다"
        );
        assert!(
            run_jumun(
                "paren_history_carry.xml",
                "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 구법은 (2021년 12월 31일을 시한으로) 계속 적용되던 것이다. 위 법률조항은 2027년 6월 30일을 시한으로 계속 적용한다.</p>"
            )
            .is_empty(),
            "carry 문장의 연혁 괄호(20211231)가 미래 시한(20270630)을 가리면 안 된다"
        );

        // #160 재검증 NB-1: `하기로 하였던`·`하기로 결정한` 연혁은 뒤의 실제
        // 시한을 가로채지 않는다. 지시형 `하기로 한다`·`하기로 결정한다`는 시한이다.
        for (sent, want) in [
            (
                "2021년 12월 31일까지 개정하기로 하였던 구법의 시한시험법 제2조는 헌법에 합치되지 아니하나 2027년 6월 30일까지 계속 적용한다",
                Some("20270630"),
            ),
            (
                "2021년 12월 31일까지 효력을 유지하기로 결정한 구법의 시한시험법 제2조는 헌법에 합치되지 아니하나 2027년 6월 30일까지 계속 적용한다",
                Some("20270630"),
            ),
            ("2021년 12월 31일까지 개정하기로 하였던 구법", None),
            (
                "위 법률조항은 2027년 6월 30일까지 개정하기로 한다",
                Some("20270630"),
            ),
            (
                "위 법률조항은 2027년 6월 30일까지 효력을 유지하기로 결정한다",
                Some("20270630"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "재검증 NB-1: {sent}");
        }

        // #160 재검증 NB-2: 종전 결정 인용(`…계속 적용한다고 하였으나`)의
        // 시한은 뒤의 실제 시한을 가로채지 않는다.
        for (sent, want) in [
            (
                "종전 결정에서 2021년 12월 31일을 시한으로 계속 적용한다고 하였으나 위 법률조항은 2027년 6월 30일을 시한으로 계속 적용한다",
                Some("20270630"),
            ),
            (
                "종전 결정에서 2021년 12월 31일을 시한으로 계속 적용한다고 하였다",
                None,
            ),
            // 양성 대조: 종전 결정과 달리 새로 정한 시한은 실제 시한이다.
            (
                "종전 결정과 달리 위 법률조항은 2027년 6월 30일을 시한으로 계속 적용한다",
                Some("20270630"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "재검증 NB-2: {sent}");
        }

        // #160 재검증 NB-3: 개입어가 16자를 넘는 적용기간 범위 종료일도
        // 시한이 아니며, 판결 표지가 낀 긴 개입어 뒤의 실제 시한은 버리지 않는다.
        for (sent, want) in [
            (
                "2020년 1월 1일부터 시행되어 과세기간에 적용되며 그 효력이 이어져 2021년 12월 31일까지 과세기간에 관한 시한시험법 제2조",
                None,
            ),
            (
                "2020년 1월 1일부터 시행되어 과세기간에 적용되며 그 효력이 이어져 2021년 12월 31일까지 과세기간에 관한 시한시험법 제2조는 헌법에 합치되지 아니하나 2027년 6월 30일을 시한으로 계속 적용한다",
                Some("20270630"),
            ),
            // 양성 대조: 판결 서술이 낀 긴 개입어 뒤 일반 `까지` 시한은 유지한다.
            (
                "2020년 1월 1일부터 시행된 시한시험법 제2조는 헌법에 합치되지 아니하나 위 법률조항은 2027년 6월 30일까지",
                Some("20270630"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "재검증 NB-3: {sent}");
        }

        // #160 재검증 NB-4: 날짜 범위 형태의 `효력을 유지` 종료일을 고정한다.
        // `효력을 유지` 동작 키워드를 빼면 범위 종료일 제외에 걸려 실패해야 한다.
        for (sent, want) in [
            (
                "2024년 1월 1일부터 2027년 12월 31일까지 효력을 유지한다",
                Some("20271231"),
            ),
            // 음성 대조: 효력 서술 없는 같은 범위 형태는 여전히 시한이 아니다.
            (
                "2024년 1월 1일부터 2027년 12월 31일까지 과세기간에 적용되는 시한시험법 제2조",
                None,
            ),
        ] {
            assert_eq!(
                detc_deadline_of(sent).as_deref(),
                want,
                "재검증 NB-4: {sent}"
            );
        }

        // #160 2라운드 BLK-1: 괄호 구제 후보는 비마스킹 후보(순위 1~3) 전부
        // 아래로 강등되고, 문장 끝 괄호·선행 연혁 절·`「」` 인용·첫 괄호
        // 맹목 반환이 실제 시한을 가로채지 않는다.
        for (sent, want) in [
            // 순위 2(까지+지시형)·순위 1(까지이다) 실제 시한이 괄호 구제를 이긴다.
            (
                "위 법률조항은 2027년 6월 30일까지 계속 적용한다 (2021년 12월 31일을 시한으로)",
                Some("20270630"),
            ),
            (
                "위 법률조항은 2027년 6월 30일까지이다 (2021년 12월 31일을 시한으로)",
                Some("20270630"),
            ),
            // 음성: 문장 끝 괄호 앞 절이 연혁·이전 결정 인용이다.
            ("구법은 개정되었다 (2021년 12월 31일을 시한으로)", None),
            (
                "종전 결정에서 정한 바에 따라 구법은 이미 개정되었다 (2021년 12월 31일을 시한으로)",
                None,
            ),
            (
                "구법은 (2021년 12월 31일을 시한으로) 개선입법이 이루어졌다",
                None,
            ),
            (
                "이전 결정에서 정한 대로 구법은 (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "이전 결정은 「(2021년 12월 31일을 시한으로) 계속 적용한다」고 하였다",
                None,
            ),
            // 괄호가 둘일 때 첫 후보를 맹목 반환하지 않는다.
            (
                "구법은 (2021년 12월 31일을 시한으로) 계속 적용하고 위 법률조항은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            // 양성 대조: 지시형 꼬리·지시형 앞 절의 문장 끝 괄호는 구제한다.
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            (
                "위 법률조항은 계속 적용한다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
            (
                "종전 결정과 달리 위 법률조항은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            // 지시형 `이루어져야 한다` 꼬리는 과거 `이루어졌다`와 구분한다.
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 개선입법이 이루어져야 한다",
                Some("20271231"),
            ),
            // 지시형 근거 없는 문장 끝 괄호는 구제하지 않는다.
            ("구법은 개선입법 대상이다 (2021년 12월 31일을 시한으로)", None),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "2라운드 BLK-1: {sent}");
        }
        // 종단: carry 문장의 문장 끝 연혁 괄호가 뒤의 미래 시한을 가려
        // 거짓 경과 결함을 만들면 안 된다.
        assert!(
            run_jumun(
                "paren_history_final_carry.xml",
                "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 구법은 개정되었다 (2021년 12월 31일을 시한으로). 위 법률조항은 2027년 6월 30일까지 계속 적용한다.</p>"
            )
            .is_empty(),
            "carry 문장의 연혁 괄호(20211231)가 미래 시한(20270630)을 가리면 안 된다"
        );

        // #160 2라운드 NB-1: 연혁 표지 변형(`다고도 하였`·`하기로 했던`·
        // `결정했던`·`결정 하였던`)도 뒤의 실제 시한을 가로채지 않는다.
        for (sent, want) in [
            (
                "종전 결정에서 2021년 12월 31일을 시한으로 계속 적용한다고도 하였으나 위 법률조항은 2027년 6월 30일을 시한으로 계속 적용한다",
                Some("20270630"),
            ),
            (
                "2021년 12월 31일까지 개정하기로 했던 구법의 시한시험법 제2조는 헌법에 합치되지 아니하나 2027년 6월 30일을 시한으로 계속 적용한다",
                Some("20270630"),
            ),
            (
                "2021년 12월 31일까지 효력을 유지하기로 결정했던 구법의 시한시험법 제2조는 헌법에 합치되지 아니하나 2027년 6월 30일을 시한으로 계속 적용한다",
                Some("20270630"),
            ),
            (
                "2021년 12월 31일까지 개정하기로 결정 하였던 구법의 시한시험법 제2조는 헌법에 합치되지 아니하나 2027년 6월 30일을 시한으로 계속 적용한다",
                Some("20270630"),
            ),
            ("2021년 12월 31일까지 개정하기로 했던 구법", None),
            // 양성 대조: 지시형 `결정한다`는 여전히 시한이다.
            (
                "위 법률조항은 2027년 6월 30일까지 효력을 유지하기로 결정한다",
                Some("20270630"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "2라운드 NB-1: {sent}");
        }

        // #160 2라운드 NB-2: 표지 스캔은 절 경계에서 끊어 뒤 절의 연혁
        // 표지가 실제 시한을 지우지 않고, `결정한 바에 따라`는 지시형이다.
        for (sent, want) in [
            (
                "위 법률조항은 2027년 6월 30일을 시한으로 계속 적용하며 종전 결정에서 정하기로 하였던 바와 달리 개정한다",
                Some("20270630"),
            ),
            (
                "위 법률조항은 2027년 6월 30일까지 개정하기로 결정한 바에 따라 계속 적용한다",
                Some("20270630"),
            ),
            // 음성 대조: 같은 절 안의 연혁 표지는 여전히 거부한다.
            (
                "종전 결정에서 2021년 12월 31일을 시한으로 계속 적용한다고 하였으나 위 법률조항은 2027년 6월 30일을 시한으로 계속 적용한다",
                Some("20270630"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "2라운드 NB-2: {sent}");
        }
        // 종단: 이미 지난 실제 시한 뒤 절의 연혁 표지 때문에 경과 결함이
        // 침묵으로 사라지면 안 된다.
        let nb2_expired = run_jumun(
            "history_marker_next_clause_expired.xml",
            "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 위 법률조항은 2025년 6월 30일을 시한으로 계속 적용하며 종전 결정에서 정하기로 하였던 바와 달리 개정한다.</p>",
        );
        assert_eq!(nb2_expired.len(), 1, "{nb2_expired:?}");
        assert_eq!(nb2_expired[0]["deadline"], "20250630");

        // #160 2라운드 NB-3: 범위 종료일 제외의 양방향 누수를 막는다.
        // 기간 수식 종료일은 개입어 표지와 무관하게 제외하고, 주제 전환
        // 절의 계사 종료일은 실제 시한으로 유지한다.
        for (sent, want) in [
            (
                "2020년 1월 1일부터 시행되어 법률조항이 적용되며 그 효력이 이어져 2021년 12월 31일까지 과세기간에 관한 시한시험법 제2조",
                None,
            ),
            (
                "2020년 1월 1일부터 그 다음 해 말인 어느 시점까지의 기간을 정하여 둔 규정에서 2021년 12월 31일까지 과세기간에 관한 시한시험법 제2조",
                None,
            ),
            (
                "2020년 1월 1일부터 시행되어 적용되며 효력이 이어지는 이 규정은 2027년 12월 31일까지이다",
                Some("20271231"),
            ),
            // 양성 대조: 범위형 `효력을 유지` 종료일은 여전히 시한이다.
            (
                "2024년 1월 1일부터 2027년 12월 31일까지 효력을 유지한다",
                Some("20271231"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "2라운드 NB-3: {sent}");
        }

        // #160 3라운드 BLK-1: 대조 토큰이 연혁 표지를 지우지 못하고,
        // 자기 절 점수·구법 주어 강등으로 뒤의 연혁 괄호가 실제 시한을
        // 가로채지 않는다.
        for (sent, want) in [
            (
                "이전 결정에서 달리 정한 대로 구법은 (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "과거 결정에서 정한 대로 구법은 (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "기존의 결정에서 정한 대로 구법은 (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "위 법률조항은 계속 적용하며 구법은 폐지됐다 (2021년 12월 31일을 시한으로)",
                None,
            ),
            (
                "위 법률조항은 계속 적용하며 구법은 효력을 잃었다 (2021년 12월 31일을 시한으로)",
                None,
            ),
            (
                "위 법률조항은 계속 적용한다 (2027년 12월 31일을 시한으로), 구법은 (2021년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            // 양성 대조: 대조 뒤 새 판결 주어의 시한은 구제한다.
            (
                "종전 결정과 달리 위 법률조항은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "3라운드 BLK-1: {sent}");
        }
        assert!(
            run_jumun(
                "paren_history_contrast_carry.xml",
                "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 이전 결정에서 달리 정한 대로 구법은 (2021년 12월 31일을 시한으로) 계속 적용한다. 위 법률조항은 2027년 6월 30일까지 계속 적용한다.</p>"
            )
            .is_empty(),
            "carry 문장의 연혁 괄호가 미래 시한을 가리면 안 된다"
        );

        // #160 3라운드 NB-1: 절 경계가 `-하고`/`-이고`를 포함하고,
        // 연결 어미 뒤 표지가 후보를 지배하면 버리지 않는다.
        for (sent, want) in [
            (
                "위 법률조항은 2027년 6월 30일을 시한으로 계속 적용하고 종전 결정에서 정하기로 하였던 바와 달리 개정한다",
                Some("20270630"),
            ),
            (
                "위 법률조항은 2027년 6월 30일을 시한으로 계속 적용되는 것이고 종전 결정에서 정하기로 하였던 바와 달리 개정한다",
                Some("20270630"),
            ),
            (
                "2021년 12월 31일을 시한으로 정하였으며 계속 적용하기로 하였던 구법과 달리 위 법률조항은 2027년 6월 30일까지 계속 적용한다",
                Some("20270630"),
            ),
            (
                "종전 결정에서 2021년 12월 31일을 시한으로 계속 적용한다고 했으나 위 법률조항은 2027년 6월 30일까지 계속 적용한다",
                Some("20270630"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "3라운드 NB-1: {sent}");
        }
        let nb1_expired = run_jumun(
            "history_marker_hago_expired.xml",
            "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 위 법률조항은 2025년 6월 30일을 시한으로 계속 적용하고 종전 결정에서 정하기로 하였던 바와 달리 개정한다.</p>",
        );
        assert_eq!(nb1_expired.len(), 1, "{nb1_expired:?}");
        assert_eq!(nb1_expired[0]["deadline"], "20250630");

        // #160 3라운드 NB-2: 지시 수식어 기간 수식과 `까지로 한다`·
        // `해당 조문은 …까지이다` 주제 전환을 양방향으로 본다.
        for (sent, want) in [
            (
                "2020년 1월 1일부터 그 다음 해 말인 어느 시점까지의 기간을 정하여 둔 규정에서 2021년 12월 31일까지 해당 과세기간에 관한 시한시험법 제2조",
                None,
            ),
            (
                "2020년 1월 1일부터 그 다음 해 말인 어느 시점까지의 기간을 정하여 둔 규정에서 2021년 12월 31일까지 그 기간에 관한 시한시험법 제2조",
                None,
            ),
            (
                "2020년 1월 1일부터 시행되어 적용되며 효력이 이어지는 이 규정은 2027년 12월 31일까지로 한다",
                Some("20271231"),
            ),
            (
                "2020년 1월 1일부터 시행되어 적용되며 효력이 이어지는 해당 조문은 2027년 12월 31일까지이다",
                Some("20271231"),
            ),
            // 음성 대조: 기간 수식 종료일은 여전히 제외한다.
            (
                "2020년 1월 1일부터 시행되어 법률조항이 적용되며 그 효력이 이어져 2021년 12월 31일까지 사업연도의 소득에 관한 시한시험법 제2조",
                None,
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "3라운드 NB-2: {sent}");
        }

        // #160 3라운드 NB-3: 지시형 어미·주어 선행·`그때까지` 꼬리의
        // 실제 괄호 시한을 구제한다.
        for (sent, want) in [
            (
                "이 법률조항은 계속 적용된다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
            (
                "이 법률조항은 효력을 유지된다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
            (
                "(2027년 12월 31일을 시한으로) 위 법률조항은 계속 적용한다",
                Some("20271231"),
            ),
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 그때까지 계속 적용한다",
                Some("20271231"),
            ),
            // 음성 대조: 연혁 앞 절의 문장 끝 괄호는 구제하지 않는다.
            ("구법은 개정되었다 (2021년 12월 31일을 시한으로)", None),
        ] {
            assert_eq!(
                detc_deadline_of(sent).as_deref(),
                want,
                "3라운드 NB-3: {sent}"
            );
        }

        // #160 4라운드 BLK-1: 대조 뒤 연혁 절 자체와 구법 주어 변형이
        // 실제 시한을 가로채지 않는다.
        for (sent, want) in [
            (
                "이전 결정에서 달리 계속 적용하기로 한 구법은 (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "종전 결정과 달리 효력을 유지하기로 한 구법은 (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "과거 결정에서 다만 계속 적용하기로 하였던 구법은 (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "위 법률조항은 계속 적용하며 구법은 효력을 상실했다 (2021년 12월 31일을 시한으로)",
                None,
            ),
            (
                "위 법률조항은 계속 적용하며 구법은 개정된 바 있다 (2021년 12월 31일을 시한으로)",
                None,
            ),
            (
                "옛 결정에서 정한 대로 구법은 (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "종래 결정에서 정한 대로 구법은 (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "구 법률조항은 (2021년 12월 31일을 시한으로) 계속 적용한다, 계속 적용한다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
            (
                "구법도 (2021년 12월 31일을 시한으로) 계속 적용한다, 계속 적용한다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
            (
                "개정 전 조항은 (2021년 12월 31일을 시한으로) 계속 적용한다, 계속 적용한다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
            // 양성 대조 유지.
            (
                "종전 결정과 달리 위 법률조항은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "4라운드 BLK-1: {sent}");
        }
        assert!(
            run_jumun(
                "paren_history_contrast_directive_carry.xml",
                "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 이전 결정에서 달리 계속 적용하기로 한 구법은 (2021년 12월 31일을 시한으로) 계속 적용한다. 위 법률조항은 2027년 6월 30일까지 계속 적용한다.</p>"
            )
            .is_empty(),
            "carry 문장의 연혁 괄호가 미래 시한을 가리면 안 된다"
        );

        // #160 4라운드 NB-1: 절 경계·대조어 선행·의결 표지 변형.
        for (sent, want) in [
            (
                "위 법률조항은 2027년 6월 30일을 시한으로 계속 적용한 뒤 종전 결정에서 정하기로 하였던 바와 달리 개정한다",
                Some("20270630"),
            ),
            (
                "위 법률조항은 2027년 6월 30일을 시한으로 계속 적용한 후 종전 결정에서 정하기로 하였던 바와 달리 개정한다",
                Some("20270630"),
            ),
            (
                "위 법률조항은 2027년 6월 30일을 시한으로 계속 적용하므로 종전 결정에서 정하기로 하였던 바와 달리 개정한다",
                Some("20270630"),
            ),
            (
                "2021년 12월 31일을 시한으로 정하였으며 달리 계속 적용하기로 하였던 구법과 달리 위 법률조항은 2027년 6월 30일까지 계속 적용한다",
                Some("20270630"),
            ),
            (
                "2021년 12월 31일을 시한으로 정하였으며 종전 결정에 따라 계속 적용하기로 하였던 구법과 달리 위 법률조항은 2027년 6월 30일까지 계속 적용한다",
                Some("20270630"),
            ),
            (
                "종전 결정에서 2021년 12월 31일을 시한으로 계속 적용하기로 의결했던 구법과 달리 위 법률조항은 2027년 6월 30일까지 계속 적용한다",
                Some("20270630"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "4라운드 NB-1: {sent}");
        }
        let nb1_r4_expired = run_jumun(
            "history_marker_han_dwi_expired.xml",
            "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 위 법률조항은 2025년 6월 30일을 시한으로 계속 적용한 뒤 종전 결정에서 정하기로 하였던 바와 달리 개정한다.</p>",
        );
        assert_eq!(nb1_r4_expired.len(), 1, "{nb1_r4_expired:?}");
        assert_eq!(nb1_r4_expired[0]["deadline"], "20250630");

        // #160 4라운드 NB-2: 기간 수식·주제 전환 변형.
        for (sent, want) in [
            (
                "2020년 1월 1일부터 그 다음 해 말인 어느 시점까지의 기간을 정하여 둔 규정에서 2021년 12월 31일까지 해당하는 과세기간에 관한 시한시험법 제2조",
                None,
            ),
            (
                "2020년 1월 1일부터 그 다음 해 말인 어느 시점까지의 기간을 정하여 둔 규정에서 2021년 12월 31일까지 이러한 기간에 관한 시한시험법 제2조",
                None,
            ),
            (
                "2020년 1월 1일부터 시행되어 적용되며 효력이 이어지는 이 법은 2027년 12월 31일까지이다",
                Some("20271231"),
            ),
            (
                "2020년 1월 1일부터 시행되어 적용되며 효력이 이어지는 해당 법령은 2027년 12월 31일까지이다",
                Some("20271231"),
            ),
            (
                "2020년 1월 1일부터 시행되어 적용되며 효력이 이어지는 이 규정은 2027년 12월 31일까지로 정함",
                Some("20271231"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "4라운드 NB-2: {sent}");
        }

        // #160 4라운드 NB-3: 괄호 구제 꼬리·주어 변형.
        for (sent, want) in [
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 입법자가 개정할 때까지 계속 적용한다",
                Some("20271231"),
            ),
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 그 날까지 계속 적용한다",
                Some("20271231"),
            ),
            (
                "(2027년 12월 31일을 시한으로) 이 조항은 계속 적용한다",
                Some("20271231"),
            ),
            (
                "(2027년 12월 31일을 시한으로) 해당 법률조항은 계속 적용한다",
                Some("20271231"),
            ),
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 효력이 유지된다",
                Some("20271231"),
            ),
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 잠정적으로 적용된다",
                Some("20271231"),
            ),
            // 음성 대조 유지.
            ("구법은 개정되었다 (2021년 12월 31일을 시한으로)", None),
        ] {
            assert_eq!(
                detc_deadline_of(sent).as_deref(),
                want,
                "4라운드 NB-3: {sent}"
            );
        }
        let nb3_r4_expired = run_jumun(
            "paren_rescue_legislator_expired.xml",
            "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 위 법률조항은 (2025년 12월 31일을 시한으로) 입법자가 개정할 때까지 계속 적용한다.</p>",
        );
        assert_eq!(nb3_r4_expired.len(), 1, "{nb3_r4_expired:?}");
        assert_eq!(nb3_r4_expired[0]["deadline"], "20251231");

        // #160 5라운드 BLK-1: 자기 절 연혁 검사와 구법 주어 일반형.
        for (sent, want) in [
            (
                "이전 결정에서 달리 계속 적용하기로 정한 옛 조항은 (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "과거 결정에서 다만 효력을 유지하던 구법이 (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "개정되기 전 조항은 (2021년 12월 31일을 시한으로) 계속 적용한다, 계속 적용한다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
            (
                "종전의 조항은 (2021년 12월 31일을 시한으로) 계속 적용한다, 계속 적용한다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
            (
                "종전 법률조항은 (2021년 12월 31일을 시한으로) 계속 적용한다, 계속 적용한다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
            (
                "종전의 조항은 (2021년 12월 31일을 시한으로) 계속 적용한다, 계속 적용한다 (2025년 12월 31일을 시한으로)",
                Some("20251231"),
            ),
            (
                "종전 결정과 달리 위 법률조항은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "5라운드 BLK-1: {sent}");
        }
        assert!(
            run_jumun(
                "paren_history_old_clause_carry.xml",
                "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 이전 결정에서 달리 계속 적용하기로 정한 옛 조항은 (2021년 12월 31일을 시한으로) 계속 적용한다. 위 법률조항은 2027년 6월 30일까지 계속 적용한다.</p>"
            )
            .is_empty(),
            "carry 문장의 연혁 괄호가 미래 시한을 가리면 안 된다"
        );
        let blk_r5_expired = run_jumun(
            "paren_history_own_clause_expired.xml",
            "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 종전의 조항은 (2021년 12월 31일을 시한으로) 계속 적용한다, 계속 적용한다 (2025년 12월 31일을 시한으로).</p>",
        );
        assert_eq!(blk_r5_expired.len(), 1, "{blk_r5_expired:?}");
        assert_eq!(blk_r5_expired[0]["deadline"], "20251231");

        // #160 5라운드 NB-1: 절 경계·주어 목록 공유.
        for (sent, want) in [
            (
                "위 법률조항은 2027년 6월 30일을 시한으로 계속 적용하는 한편 종전 결정에서 정하기로 하였던 바와 달리 개정한다",
                Some("20270630"),
            ),
            (
                "위 법률조항은 2027년 6월 30일을 시한으로 계속 적용하는 동시에 종전 결정에서 정하기로 하였던 바와 달리 개정한다",
                Some("20270630"),
            ),
            (
                "2021년 12월 31일을 시한으로 정하였으며 달리 계속 적용하기로 하였던 구법과 달리 이 조항은 2027년 6월 30일까지 계속 적용한다",
                Some("20270630"),
            ),
            (
                "2021년 12월 31일을 시한으로 정하였으며 달리 계속 적용하기로 하였던 구법과 달리 해당 조항은 2027년 6월 30일까지 계속 적용한다",
                Some("20270630"),
            ),
            (
                "2021년 12월 31일을 시한으로 정하였으며 달리 계속 적용하기로 하였던 종전 조항과 달리 위 법률조항은 2027년 6월 30일까지 계속 적용한다",
                Some("20270630"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "5라운드 NB-1: {sent}");
        }

        // #160 5라운드 NB-2: 기간 수식 일반형·`까지로 본다`.
        for (sent, want) in [
            (
                "2020년 1월 1일부터 그 다음 해 말인 어느 시점까지의 기간을 정하여 둔 규정에서 2021년 12월 31일까지 그 해의 과세기간에 관한 시한시험법 제2조",
                None,
            ),
            (
                "2020년 1월 1일부터 시행되어 적용되며 효력이 이어지는 이 규정은 2027년 12월 31일까지로 본다",
                Some("20271231"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "5라운드 NB-2: {sent}");
        }

        // #160 5라운드 NB-3: 지시형 꼬리 일반형.
        for (sent, want) in [
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 입법자는 그때까지 개정하여야 한다",
                Some("20271231"),
            ),
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 국회는 그때까지 개정하여야 한다",
                Some("20271231"),
            ),
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 효력은 유지된다",
                Some("20271231"),
            ),
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 계속하여 적용한다",
                Some("20271231"),
            ),
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 적용을 계속한다",
                Some("20271231"),
            ),
            (
                "(2027년 12월 31일을 시한으로) 위 법조항은 계속 적용한다",
                Some("20271231"),
            ),
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 당분간 계속 적용한다",
                Some("20271231"),
            ),
            // 음성 대조: 구법 주어 꼬리는 구제하지 않는다.
            ("(2021년 12월 31일을 시한으로) 구법은 계속 적용한다", None),
        ] {
            assert_eq!(
                detc_deadline_of(sent).as_deref(),
                want,
                "5라운드 NB-3: {sent}"
            );
        }

        // #160 6라운드 BLK-1: 쉼표 휴지와 연혁 비교 꼬리.
        for (sent, want) in [
            (
                "종전의 조항은, (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "종전 결정에서 정한 바에 따라, (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "이전 결정에서 달리 정한 대로, (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            ("구법은, (2021년 12월 31일을 시한으로) 계속 적용한다", None),
            (
                "위 법률조항은 (2021년 12월 31일을 시한으로) 구법과 마찬가지로 계속 적용한다",
                None,
            ),
            (
                "(2021년 12월 31일을 시한으로) 옛 조항과 같이 계속 적용한다",
                None,
            ),
            (
                "위 법률조항은 (2021년 12월 31일을 시한으로) 개정 전 조항과 마찬가지로 계속 적용한다",
                None,
            ),
            // 양성 대조: 판결 주어 뒤 쉼표와 대조 뒤 새 주어는 구제한다.
            (
                "위 법률조항은, (2025년 12월 31일을 시한으로) 계속 적용한다",
                Some("20251231"),
            ),
            (
                "종전 결정과 달리 위 법률조항은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            (
                "종전의 조항은 (2021년 12월 31일을 시한으로) 계속 적용한다, 계속 적용한다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "6라운드 BLK-1: {sent}");
        }
        assert!(
            run_jumun(
                "paren_history_comma_carry.xml",
                "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 종전의 조항은, (2021년 12월 31일을 시한으로) 계속 적용한다. 위 법률조항은 2027년 6월 30일까지 계속 적용한다.</p>"
            )
            .is_empty(),
            "carry 문장의 연혁 괄호가 미래 시한을 가리면 안 된다"
        );

        // #160 6라운드 NB-1/NB-2/NB-3 변형.
        for (sent, want) in [
            (
                "위 법률조항은 2027년 6월 30일을 시한으로 계속 적용하는 반면 종전 결정에서 정하기로 하였던 바와 달리 개정한다",
                Some("20270630"),
            ),
            (
                "위 법률조항은 2027년 6월 30일을 시한으로 계속 적용하는 데 반하여 종전 결정에서 정하기로 하였던 바와 달리 개정한다",
                Some("20270630"),
            ),
            (
                "2021년 12월 31일을 시한으로 정하였으며 달리 계속 적용하기로 하였던 옛 법률조항과 달리 위 법률조항은 2027년 6월 30일까지 계속 적용한다",
                Some("20270630"),
            ),
            (
                "2021년 12월 31일을 시한으로 정하였으며 달리 계속 적용하기로 하였던 구법과 달리 위 법조항은 2027년 6월 30일까지 계속 적용한다",
                Some("20270630"),
            ),
            (
                "2020년 1월 1일부터 그 다음 해 말인 어느 시점까지의 기간을 정하여 둔 규정에서 2021년 12월 31일까지 해당 과세연도에 관한 시한시험법 제2조",
                None,
            ),
            (
                "2020년 1월 1일부터 시행되어 적용되며 효력이 이어지는 이 규정은 2027년 12월 31일까지로 간주한다",
                Some("20271231"),
            ),
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 한시적으로 적용된다",
                Some("20271231"),
            ),
            (
                "종전의 조항은 (2021년 12월 31일을 시한으로) 계속 적용하나 계속 적용한다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
            (
                "종전의 조항은 (2021년 12월 31일을 시한으로) 계속 적용하되 계속 적용한다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "6라운드 NB: {sent}");
        }

        // #160 7라운드 BLK-1: 쉼표 휴지는 술어 존재로 판단한다.
        for (sent, want) in [
            (
                "종전 결정에 따르면, (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "종전 결정에 의하면, (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "종전 결정에서 정한 바에 의하여, (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "이전 결정의 취지에 비추어, (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "종전 결정에서 정하였는바, (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            ("종전의 조항도, (2021년 12월 31일을 시한으로) 계속 적용한다", None),
            ("구법 역시, (2021년 12월 31일을 시한으로) 계속 적용한다", None),
            (
                "위 법률조항은, (2025년 12월 31일을 시한으로) 계속 적용한다",
                Some("20251231"),
            ),
            (
                "종전의 조항은 (2021년 12월 31일을 시한으로) 계속 적용한다, 계속 적용한다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "7라운드 BLK-1: {sent}");
        }
        assert!(
            run_jumun(
                "paren_history_adverbial_comma_carry.xml",
                "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 종전 결정에 따르면, (2021년 12월 31일을 시한으로) 계속 적용한다. 위 법률조항은 2027년 6월 30일까지 계속 적용한다.</p>"
            )
            .is_empty(),
            "carry 문장의 연혁 부사구 쉼표가 미래 시한을 가리면 안 된다"
        );

        // #160 7라운드 NB 변형.
        for (sent, want) in [
            (
                "위 법률조항은 (2021년 12월 31일을 시한으로) 구 법률조항과 마찬가지로 계속 적용한다",
                None,
            ),
            (
                "위 법률조항은 (2021년 12월 31일을 시한으로) 이전 조항과 마찬가지로 계속 적용한다",
                None,
            ),
            (
                "위 법률조항은 (2021년 12월 31일을 시한으로) 구법과 다름없이 계속 적용한다",
                None,
            ),
            (
                "위 법률조항은 (2021년 12월 31일을 시한으로) 구법에서 정한 바와 마찬가지로 계속 적용한다",
                None,
            ),
            (
                "종전 결정과 달리 위 법조항은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            (
                "종전 결정과 달리 해당 법률조항은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            (
                "종전 결정과 달리 이 조항은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            (
                "종전 결정과 달리 해당 조항은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            (
                "위 법률조항은 2027년 6월 30일을 시한으로 계속 적용하는 데 비해 종전 결정에서 정하기로 하였던 바와 달리 개정한다",
                Some("20270630"),
            ),
            (
                "2020년 1월 1일부터 그 다음 해 말인 어느 시점까지의 기간을 정하여 둔 규정에서 2021년 12월 31일까지 해당 회계연도에 관한 시한시험법 제2조",
                None,
            ),
            (
                "2020년 1월 1일부터 시행되어 적용되며 효력이 이어지는 이 규정은 2027년 12월 31일까지로 의제한다",
                Some("20271231"),
            ),
            (
                "위 법률조항은 (2027년 12월 31일을 시한으로) 한시적으로 효력을 가진다",
                Some("20271231"),
            ),
            (
                "종전의 조항은 (2021년 12월 31일을 시한으로) 계속 적용하더라도 계속 적용한다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "7라운드 NB: {sent}");
        }

        // #160 8라운드 BLK-1/BLK-2: 내장 술어·지배 부사구·대조 쉼표.
        for (sent, want) in [
            (
                "종전 결정에서 계속 적용한다고 한 바에 따르면, (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "종전 결정에서 계속 적용한다고 하였으므로, (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "종전 결정에서 위 조항이 계속 적용된다고 본 취지에 비추어, (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "종전 결정에 따르면, 위 법률조항은 (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "종전 결정에 따르면 위 법률조항은 (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "종전 결정의 취지에 따라, 위 조항은 (2021년 12월 31일을 시한으로) 계속 적용한다",
                None,
            ),
            (
                "종전 결정과 달리, (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            (
                "종전 결정과 달리, 위 법률조항은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "8라운드 BLK: {sent}");
        }
        assert!(
            run_jumun(
                "paren_history_governing_carry.xml",
                "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 종전 결정에 따르면, 위 법률조항은 (2021년 12월 31일을 시한으로) 계속 적용한다. 위 법률조항은 2027년 6월 30일까지 계속 적용한다.</p>"
            )
            .is_empty(),
            "carry 문장의 지배 연혁 부사구가 미래 시한을 가리면 안 된다"
        );
        assert_eq!(
            run_jumun(
                "paren_contrast_comma_expired.xml",
                "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 종전 결정과 달리, (2025년 12월 31일을 시한으로) 계속 적용한다.</p>"
            )
            .len(),
            1,
            "대조 쉼표 뒤 만료 시한을 침묵 미탐하면 안 된다"
        );

        // #160 8라운드 NB 변형.
        for (sent, want) in [
            (
                "위 법률조항은 (2021년 12월 31일을 시한으로) 구 조항과 마찬가지로 계속 적용한다",
                None,
            ),
            (
                "위 법률조항은 (2021년 12월 31일을 시한으로) 이전 법률조항과 마찬가지로 계속 적용한다",
                None,
            ),
            (
                "위 법률조항은 (2021년 12월 31일을 시한으로) 구법의 경우와 마찬가지로 계속 적용한다",
                None,
            ),
            (
                "종전 결정과 달리 위 조문은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            (
                "종전 결정과 달리 본 법률조항은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            (
                "종전 결정과 달리 해당 법조항은 (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            (
                "종전 결정은 이미 실효된 바 있다, (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            (
                "구법은 이미 폐지된 바 있다, (2027년 12월 31일을 시한으로) 계속 적용한다",
                Some("20271231"),
            ),
            (
                "종전의 조항은 (2021년 12월 31일을 시한으로) 계속 적용하여 왔다, 계속 적용한다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
            (
                "종전의 조항은 (2021년 12월 31일을 시한으로) 계속 적용하기로 한다, 계속 적용한다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
            (
                "위 법률조항은 2027년 6월 30일을 시한으로 계속 적용하는 데 반해 종전 결정에서 정하기로 하였던 바와 달리 개정한다",
                Some("20270630"),
            ),
            (
                "종전의 조항은 (2021년 12월 31일을 시한으로) 계속 적용할지라도 계속 적용한다 (2027년 12월 31일을 시한으로)",
                Some("20271231"),
            ),
        ] {
            assert_eq!(detc_deadline_of(sent).as_deref(), want, "8라운드 NB: {sent}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #24 §5: 시한을 못 읽은 헌법불합치는 결함 없이 버려지면 안 되고,
    /// 중복 제거 표시는 검사 전에 넣으면 안 된다. 처음 대상이 미래 시한·구판
    /// 문구 조건으로 건너뛰어져도 뒤의 같은 대상은 다시 검사해야 하며,
    /// 항 대상 뒤의 조 전체 대상은 중복 결함이 되면 안 된다.
    #[test]
    fn issue_24_detc_no_deadline_fault_and_dedup_after_check() {
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "L24", "name": "시한시험법", "effective": "20200101",
            "articles": [{"code": 2000, "text": "제2조(시험) 시험을 한다.",
                "paras": [{"no": 1, "text": "① 시험을 한다.", "items": []}]}]
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let ck = Checker::new(vec![law], "20260101".into());
        let run = |jumun: &str| {
            let xml = format!(
                "<DetcService><사건번호>2024헌바24</사건번호><종국일자>20240601</종국일자>\
                 <주문>{jumun}</주문></DetcService>"
            );
            detc_bytes_tracked(&ck, "t.xml", xml.as_bytes(), "20260101")
                .unwrap()
                .0
                .faults
        };
        // 양성: 시한이 없으면 시한 미확인 결함으로 드러난다 (침묵 소실 금지).
        let no_dl = run("<p>시한시험법 제2조는 헌법에 합치되지 아니한다.</p>");
        assert_eq!(no_dl.len(), 1, "{no_dl:?}");
        assert_eq!(no_dl[0]["ruling"], "헌법불합치");
        assert_eq!(no_dl[0]["deadline"], "");
        // #179 NB-2: 받침 없는 `제2조` 는 `가`, 받침 있는 `제2조 제1항` 은 `이`.
        assert!(
            no_dl[0]["msg"]
                .as_str()
                .unwrap()
                .contains("제2조가 현행 원문에 있다"),
            "{no_dl:?}"
        );
        let no_dl_para = run("<p>시한시험법 제2조제1항은 헌법에 합치되지 아니한다.</p>");
        assert_eq!(no_dl_para.len(), 1, "{no_dl_para:?}");
        assert_eq!(no_dl_para[0]["deadline"], "");
        assert!(
            no_dl_para[0]["msg"]
                .as_str()
                .unwrap()
                .contains("제2조 제1항이 현행 원문에 있다"),
            "{no_dl_para:?}"
        );
        assert!(
            no_dl[0]["msg"].as_str().unwrap().contains("시한 미확인"),
            "{no_dl:?}"
        );
        // 달력에 없는 시한 표기도 못 읽은 시한이라 같은 방식으로 드러난다.
        let bad_dl = run(
            "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 2025. 13. 40.까지 개선입법을 하여야 한다.</p>",
        );
        assert_eq!(bad_dl.len(), 1, "{bad_dl:?}");
        assert_eq!(bad_dl[0]["deadline"], "");
        // 음성 대조: 미래 시한은 아직 결함이 아니고, 합헌은 결함이 아니다.
        assert!(run(
            "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 2027년 12월 31일까지 개선입법을 하여야 한다.</p>"
        )
        .is_empty());
        assert!(run("<p>시한시험법 제2조는 헌법에 위반되지 아니한다.</p>").is_empty());
        // 양성 대조: 지난 시한은 기존대로 시한을 실어 결함이 된다.
        let past = run(
            "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 2025년 12월 31일까지 개선입법을 하여야 한다.</p>",
        );
        assert_eq!(past.len(), 1, "{past:?}");
        assert_eq!(past[0]["deadline"], "20251231");
        // #179 NB-2: 시한 경과 분기도 받침에 맞는 조사를 쓴다.
        assert!(
            past[0]["msg"]
                .as_str()
                .unwrap()
                .contains("제2조가 현행 원문에 있다"),
            "{past:?}"
        );
        let past_para = run(
            "<p>시한시험법 제2조제1항은 헌법에 합치되지 아니한다. 2025년 12월 31일까지 개선입법을 하여야 한다.</p>",
        );
        assert_eq!(past_para.len(), 1, "{past_para:?}");
        assert_eq!(past_para[0]["deadline"], "20251231");
        assert!(
            past_para[0]["msg"]
                .as_str()
                .unwrap()
                .contains("제2조 제1항이 현행 원문에 있다"),
            "{past_para:?}"
        );
        // 중복 제거 선행 금지: 미래 시한으로 건너뛴 대상 뒤의 위헌 대상은 살아야 한다.
        let skip_then = run(
            "<p>시한시험법 제2조는 헌법에 합치되지 아니한다. 2027년 12월 31일까지 개선입법을 하여야 한다.</p>\
             <p>시한시험법 제2조는 헌법에 위반된다.</p>",
        );
        assert_eq!(skip_then.len(), 1, "{skip_then:?}");
        assert_eq!(skip_then[0]["ruling"], "위헌");
        // 항 대상 뒤 조 전체 대상, 조 전체 뒤 항 대상 모두 결함 1건이다.
        let para_whole = run(
            "<p>시한시험법 제2조제1항은 헌법에 위반된다.</p><p>시한시험법 제2조는 헌법에 위반된다.</p>",
        );
        assert_eq!(para_whole.len(), 1, "{para_whole:?}");
        let whole_para = run(
            "<p>시한시험법 제2조는 헌법에 위반된다.</p><p>시한시험법 제2조제1항은 헌법에 위반된다.</p>",
        );
        assert_eq!(whole_para.len(), 1, "{whole_para:?}");
        // #179 NB-2: 위헌 분기의 조사도 받침에 맞는다.
        assert!(
            para_whole[0]["msg"]
                .as_str()
                .unwrap()
                .contains("제2조 제1항이 현행 원문에 아직 있다"),
            "{para_whole:?}"
        );
        assert!(
            whole_para[0]["msg"]
                .as_str()
                .unwrap()
                .contains("제2조가 현행 원문에 아직 있다"),
            "{whole_para:?}"
        );
        // prec 도 같은 중복 규칙: 항 대상 뒤 조 전체 대상은 중복 결함이 아니다.
        let mk = |v: serde_json::Value| {
            let lin: LawIn = serde_json::from_value(v).unwrap();
            compact_law(lin, "20260101", true).unwrap()
        };
        let parent = mk(serde_json::json!({
            "id": "001000", "name": "가시험법", "kind": "법률",
            "effective": "20240101", "base_date": "20240101",
            "articles": [{"code": 10000, "text": "제10조(위임) 세부 기준은 대통령령으로 정한다.", "paras": []}]
        }));
        let decree = mk(serde_json::json!({
            "id": "002000", "name": "가시험법 시행령", "kind": "대통령령",
            "effective": "20240101", "base_date": "20240101",
            "articles": [{"code": 5000, "text": "제5조(한도)", "paras": [
                {"no": 1, "text": "① 신청 한도는 과세표준 외 가산금까지 포함한다.", "items": []}]}]
        }));
        let pck = Checker::new(vec![parent, decree], "20260101".into());
        let pxml = "<PrecService><사건번호>2024두1</사건번호><선고일자>20250601</선고일자>\
            <법원명>대법원</법원명><판결요지>가시험법 시행령 제5조 제1항은 모법인 가시험법 제10조의 \
            위임범위를 벗어나 무효이다. 가시험법 시행령 제5조는 모법인 가시험법 제10조의 \
            위임범위를 벗어나 무효이다.</판결요지></PrecService>";
        let (po, _) = prec_bytes_tracked(&pck, "p.xml", pxml.as_bytes()).unwrap();
        assert_eq!(po.faults.len(), 1, "{:?}", po.faults);
        assert_eq!(po.faults[0]["para"], 1);
        // #179 NB-2: prec 메시지의 조사도 받침에 맞는다(항=받침 있음).
        assert!(
            po.faults[0]["msg"]
                .as_str()
                .unwrap()
                .contains("제5조 제1항이 현행 하위법령 원문에 아직 있다"),
            "{:?}",
            po.faults
        );
        // #179 NB-2 대조: 받침 없는 `제5조` 는 `가`.
        let pxml_whole = "<PrecService><사건번호>2024두3</사건번호><선고일자>20250601</선고일자>\
            <법원명>대법원</법원명><판결요지>가시험법 시행령 제5조는 모법인 가시험법 제10조의 \
            위임범위를 벗어나 무효이다.</판결요지></PrecService>";
        let (po_whole, _) = prec_bytes_tracked(&pck, "p3.xml", pxml_whole.as_bytes()).unwrap();
        assert_eq!(po_whole.faults.len(), 1, "{:?}", po_whole.faults);
        assert_eq!(po_whole.faults[0]["para"], 0);
        assert!(
            po_whole.faults[0]["msg"]
                .as_str()
                .unwrap()
                .contains("제5조가 현행 하위법령 원문에 아직 있다"),
            "{:?}",
            po_whole.faults
        );
        // #179 NB-1: prec 도 구판 주문으로 건너뛴 대상이 판결요지의 현행 문구로
        // 다시 나오면 결함이어야 한다(skip-then-emit, INV-10 양성 대조).
        let pxml_skip_then_emit =
            "<PrecService><사건번호>2024두4</사건번호><선고일자>20250601</선고일자>\
            <법원명>대법원</법원명>\
            <주문>구 「가시험법 시행령」 제5조 제1항 중 ‘없는문구’ 부분은 법률의 위임 없이 \
            납세의무를 확장한 것으로서 효력이 없다.</주문>\
            <판결요지>가시험법 시행령 제5조 제1항은 모법인 가시험법 제10조의 위임범위를 \
            벗어나 무효이다.</판결요지></PrecService>";
        let (po_ste, _) =
            prec_bytes_tracked(&pck, "p4.xml", pxml_skip_then_emit.as_bytes()).unwrap();
        assert_eq!(po_ste.faults.len(), 1, "{:?}", po_ste.faults);
        assert_eq!(po_ste.faults[0]["para"], 1);
        assert_eq!(po_ste.faults[0]["old_version"], false);
        // 음성 대조(INV-10): 구판 주문만 있고 현행 문구가 없으면 결함이 아니다.
        let pxml_old_only =
            "<PrecService><사건번호>2024두5</사건번호><선고일자>20250601</선고일자>\
            <법원명>대법원</법원명>\
            <주문>구 「가시험법 시행령」 제5조 제1항 중 ‘없는문구’ 부분은 법률의 위임 없이 \
            납세의무를 확장한 것으로서 효력이 없다.</주문></PrecService>";
        let (po_old_only, _) =
            prec_bytes_tracked(&pck, "p5.xml", pxml_old_only.as_bytes()).unwrap();
        assert_eq!(po_old_only.faults.len(), 0, "{:?}", po_old_only.faults);
        // 부분 문구로 건너뛴 대상(부분 대상, 현행 문구 부재) 뒤 현행 문구 재등장도 같다.
        let pxml_partial_ste =
            "<PrecService><사건번호>2024두6</사건번호><선고일자>20250601</선고일자>\
            <법원명>대법원</법원명>\
            <주문>가시험법 시행령 제5조 제1항 중 ‘없는문구’ 부분은 법률의 위임 없이 \
            납세의무를 확장한 것으로서 효력이 없다.</주문>\
            <판결요지>가시험법 시행령 제5조 제1항은 모법인 가시험법 제10조의 위임범위를 \
            벗어나 무효이다.</판결요지></PrecService>";
        let (po_partial_ste, _) =
            prec_bytes_tracked(&pck, "p6.xml", pxml_partial_ste.as_bytes()).unwrap();
        assert_eq!(
            po_partial_ste.faults.len(),
            1,
            "{:?}",
            po_partial_ste.faults
        );
        assert_eq!(po_partial_ste.faults[0]["para"], 1);
        assert_eq!(po_partial_ste.faults[0]["old_version"], false);
    }

    #[test]
    fn issue_24_detc_prec_without_content_fields_are_not_seen() {
        // INV-03: 주문·전문(detc)이나 판결 내용 섹션(prec)이 하나도 없는 XML 은
        // 파싱만 됐다고 `seen` 으로 세지 않는다. 엉뚱한 루트·이름공간 필드만 있는
        // 파일이 디렉터리를 채우면 헌재/판례 대조가 수행된 것처럼 공허 통과한다 (#24).
        let ck = Checker::new(vec![], "20260101".into());
        for (name, xml) in [
            ("wrong_root.xml", "<root><bar>본문</bar></root>"),
            (
                "namespaced.xml",
                "<x:DetcService xmlns:x=\"urn:t\"><x:주문>시험법 제2조는 헌법에 위반된다.</x:주문></x:DetcService>",
            ),
            (
                "case_only.xml",
                "<DetcService><사건번호>2024헌바1</사건번호><종국일자>20250115</종국일자></DetcService>",
            ),
            (
                "empty_fields.xml",
                "<DetcService><주문>  </주문><전문></전문></DetcService>",
            ),
        ] {
            let (o, _) = detc_bytes_tracked(&ck, name, xml.as_bytes(), "20260101").unwrap();
            assert!(!o.seen && o.faults.is_empty(), "{name}: seen={}", o.seen);
            assert!(
                o.skip.as_deref().unwrap_or("").contains("주문·전문 없음"),
                "{name}: skip={:?}",
                o.skip
            );
        }
        // 대조 양성: 주문이 있거나 전문만 있어도 읽은 것으로 센다.
        for (name, xml) in [
            (
                "jumun.xml",
                "<DetcService><사건번호>2024헌바2</사건번호><주문>시험법 제2조는 헌법에 위반되지 아니한다.</주문></DetcService>",
            ),
            (
                "full_only.xml",
                "<DetcService><사건번호>2024헌바3</사건번호><전문>이유를 적는다.</전문></DetcService>",
            ),
        ] {
            let (o, _) = detc_bytes_tracked(&ck, name, xml.as_bytes(), "20260101").unwrap();
            assert!(o.seen && o.skip.is_none() && o.faults.is_empty(), "{name}");
        }
        // prec 도 같은 규칙: 내용 섹션이 전부 비면 seen 이 아니다.
        for (name, xml) in [
            ("prec_wrong.xml", "<root><bar>본문</bar></root>"),
            (
                "prec_case_only.xml",
                "<PrecService><사건번호>2024다1</사건번호><법원명>대법원</법원명></PrecService>",
            ),
        ] {
            let (o, _) = prec_bytes_tracked(&ck, name, xml.as_bytes()).unwrap();
            assert!(!o.seen && o.faults.is_empty(), "{name}: seen={}", o.seen);
            assert!(o.skip.is_some(), "{name}: skip={:?}", o.skip);
        }
        // 대조 양성: 판결요지가 있거나, 하급심이라 법원명만으로 걸러지는 파일은 seen 이다.
        for (name, xml) in [
            (
                "prec_yoji.xml",
                "<PrecService><사건번호>2024다2</사건번호><법원명>대법원</법원명><판결요지>요지를 적는다.</판결요지></PrecService>",
            ),
            (
                "prec_lower.xml",
                "<PrecService><사건번호>2024나3</사건번호><법원명>서울고등법원</법원명></PrecService>",
            ),
        ] {
            let (o, _) = prec_bytes_tracked(&ck, name, xml.as_bytes()).unwrap();
            assert!(o.seen && o.skip.is_none() && o.faults.is_empty(), "{name}");
        }
    }

    #[test]
    fn issue_24_xml_input_size_cap_skips_oversized_files() {
        // #24 §5: XML 을 통째로 읽는 세 리더(detc_file·prec_file·expc_file)는
        // `MAX_XML_INPUT_BYTES`(64 MiB, 봉투 캐시 상한과 일치)를 넘는 입력을
        // 읽지 않고 skip 으로 가시화해야 한다. 상한 가드가 없으면 거대 파일이
        // 통째로 읽힌 뒤 "XML 파싱 실패" skip 으로 흐려져 진짜 파싱 오류와
        // 구분되지 않는다 (#24 §5).
        let dir =
            std::env::temp_dir().join(format!("klaw_check_24_sizecap_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let big = dir.join("big.xml");
        {
            // 스파스 파일: 디스크를 다 쓰지 않고 상한+1바이트 길이를 만든다.
            let f = std::fs::File::create(&big).unwrap();
            f.set_len(MAX_XML_INPUT_BYTES + 1).unwrap();
        }
        let ck = Checker::new(vec![], "20260101".into());
        let path = big.to_str().unwrap();
        let d = detc_file(&ck, path, "20260101").unwrap();
        assert!(!d.seen, "detc_file seen={}", d.seen);
        assert!(
            d.skip
                .as_deref()
                .unwrap_or("")
                .contains("입력 크기 상한 초과"),
            "detc_file skip={:?}",
            d.skip
        );
        let p = prec_file(&ck, path).unwrap();
        assert!(!p.seen, "prec_file seen={}", p.seen);
        assert!(
            p.skip
                .as_deref()
                .unwrap_or("")
                .contains("입력 크기 상한 초과"),
            "prec_file skip={:?}",
            p.skip
        );
        let e = expc_file(&ck, path).unwrap();
        assert!(!e.seen, "expc_file seen={}", e.seen);
        assert!(
            e.skip
                .as_deref()
                .unwrap_or("")
                .contains("입력 크기 상한 초과"),
            "expc_file skip={:?}",
            e.skip
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 경계 대조(#264 validNB-2, INV-10): 정확히 `MAX_XML_INPUT_BYTES` 바이트인
    /// *유효* XML 3종은 크기 스킵되지 않고 실제로 읽혀야 한다.
    ///
    /// [`issue_24_xml_input_size_cap_skips_oversized_files`] 는 `MAX + 1` 스파스
    /// 파일 하나만 검사하므로 `>` 를 `>=` 로 바꿔도 두 테스트가 모두 통과한다(그
    /// 뮤턴트가 SURVIVED 로 남은 이유). 이 경계 파일은 `>=` 뮤턴트와 "무조건
    /// 스킵" 뮤턴트를 각각 죽인다.
    #[test]
    fn issue_24_xml_input_size_cap_boundary_is_read_not_skipped() {
        let cap = MAX_XML_INPUT_BYTES as usize;
        let ck = Checker::new(vec![], "20260101".into());
        let dir =
            std::env::temp_dir().join(format!("klaw_check_24_sizecap_bnd_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // head + "<!--" + 'a' * n + "-->" + tail 이 정확히 cap 바이트가 되도록 채운다.
        let pad = |head: &str, tail: &str| -> String {
            let fixed = head.len() + tail.len() + 7; // "<!--"(4) + "-->"(3)
            assert!(fixed < cap, "fixture 골격이 상한을 초과: {fixed}");
            format!("{head}<!--{}-->{tail}", "a".repeat(cap - fixed))
        };
        let detc = pad(
            "<DetcService><사건번호>2024헌바24</사건번호><종국일자>20240601</종국일자><주문><p>시한시험법 제2조는 헌법에 합치되지 아니한다. 2027년 12월 31일까지 개선입법을 하여야 한다.</p></주문>",
            "</DetcService>",
        );
        let prec = pad(
            "<PrecService><사건번호>2024다2</사건번호><법원명>대법원</법원명><판결요지>민법 제750조는 불법행위의 성립요건으로 고의를 요한다.</판결요지>",
            "</PrecService>",
        );
        let expc = pad(
            "<ExpcService><사건번호>2020다123</사건번호><판결유형>전원합의체</판결유형><이유>법원공시대상회부사건의 기준은 독립적인 판단기준이다.</이유>",
            "</ExpcService>",
        );
        for (name, xml, who) in [
            ("bnd_detc.xml", detc, "detc_file"),
            ("bnd_prec.xml", prec, "prec_file"),
            ("bnd_expc.xml", expc, "expc_file"),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, xml.as_bytes()).unwrap();
            let len = std::fs::metadata(&path).unwrap().len() as usize;
            assert_eq!(len, cap, "{name} 경계 파일 길이");
            let (seen, skip) = match who {
                "detc_file" => {
                    let o = detc_file(&ck, path.to_str().unwrap(), "20260101").unwrap();
                    (o.seen, o.skip)
                }
                "prec_file" => {
                    let o = prec_file(&ck, path.to_str().unwrap()).unwrap();
                    (o.seen, o.skip)
                }
                _ => {
                    let o = expc_file(&ck, path.to_str().unwrap()).unwrap();
                    (o.seen, o.skip)
                }
            };
            assert!(
                !skip
                    .as_deref()
                    .unwrap_or("")
                    .contains("입력 크기 상한 초과"),
                "{who} 경계 파일이 크기 스킵됨 skip={skip:?}"
            );
            assert!(
                seen,
                "{who} 경계 파일이 읽히지 않음 seen={seen} skip={skip:?}"
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn issue_24_nested_same_name_field_is_not_duplicated() {
        // 같은 이름 필드가 중첩되면 바깥 텍스트가 안쪽을 이미 포함하므로
        // 안쪽을 다시 이어 붙이면 본문이 중복된다 (#24). 형제 반복은 그대로 합친다.
        let doc = roxmltree::Document::parse(
            "<DetcService><주문>가<주문>나</주문>다</주문><주문>라</주문></DetcService>",
        )
        .unwrap();
        let fields = collect_want_fields(doc.root_element(), &["주문"]);
        assert_eq!(fields.get("주문").map(|s| s.as_str()), Some("가나다\n라\n"));
    }

    #[test]
    fn detc_parses_nested_xml_multi_arts_same_law_and_para_dedup() {
        let dir = std::env::temp_dir().join(format!("klaw_detc_554_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let xml_path = dir.join("case1.xml");
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<DetcService>
  <사건번호>2025헌바1</사건번호>
  <종국일자>20250601</종국일자>
  <주문><p>1. 시험법 제2조제1항 및 제2조제2항은 헌법에 위반된다.</p><p>2. 같은 법 제4조부터 제6조까지는 헌법에 위반되지 아니하고, 같은 법 제7조는 헌법에 위반된다.</p></주문>
</DetcService>"#;
        std::fs::write(&xml_path, xml).unwrap();
        let mk_art = |para_cnt: i64| Art {
            deleted: false,
            aeff: "20200101".into(),
            paras: (1..=para_cnt)
                .map(|p| Para {
                    no: Code::S(p),
                    deleted: false,
                    items: vec![],
                })
                .collect(),
            amend: String::new(),
            body: String::new(),
            note_detc_cases: vec![],
        };
        let mut arts = IndexMap::new();
        arts.insert(Code::S(2000), vec![mk_art(2)]);
        arts.insert(Code::S(4000), vec![mk_art(1)]);
        arts.insert(Code::S(5000), vec![mk_art(1)]);
        arts.insert(Code::S(6000), vec![mk_art(1)]);
        arts.insert(Code::S(7000), vec![mk_art(1)]);
        let law = Law {
            id: "L1".into(),
            name: "시험법".into(),
            context: false,
            leff: "20200101".into(),
            have: HashSet::new(),
            annex_unsure: false,
            annex_known: true,
            arts,
            add: None,
            signals: vec![],
            periods: vec![],
            expiries: vec![],
            base_date: String::new(),
            doc: None,
            doc_date: String::new(),
            reg_date: String::new(),
            old_version: false,
            eff_digits: "20200101".into(),
            kind: String::new(),
            mst: String::new(),
            effective_raw: String::new(),
            doc_date_raw: String::new(),
            prom_date: String::new(),
        };
        let ck = Checker::new(vec![law], "20260101".into());
        let fs = detc_file(&ck, xml_path.to_str().unwrap(), "20260101")
            .unwrap()
            .faults;
        let _ = std::fs::remove_dir_all(&dir);
        let msgs: Vec<&str> = fs
            .iter()
            .filter_map(|f| f.get("msg").and_then(|v| v.as_str()))
            .collect();
        // 제2조 제1항, 제2조 제2항(같은 조 다른 항 모두 보존), 같은 법 제7조(합헌 뒤 위헌 절에서 같은 법 해소) = 3건
        assert_eq!(fs.len(), 3, "expected 3 detc faults, got: {msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("제2조 제1항")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("제2조 제2항")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("제7조")), "{msgs:?}");
    }

    #[test]
    fn detc_mixed_ruling_sentence_keeps_each_clause_ruling() {
        // #24: 한 문장에 합헌·위헌 절이 함께 있으면 판정 목록 순서가 아니라
        // 절마다 자기 판정을 가져야 한다. 합헌 절 대상이 위헌 결함으로 새거나
        // 위헌 절 대상이 합헌으로 사라지면 안 된다 (INV-02·INV-05).
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "L24M", "name": "시험법", "effective": "20200101",
            "articles": [
                {"code": 1000, "text": "제1조(시험) 시험을 한다.", "paras": [{"no": 1, "text": "① 시험을 한다.", "items": []}]},
                {"code": 2000, "text": "제2조(시험) 시험을 한다.", "paras": [{"no": 1, "text": "① 시험을 한다.", "items": []}]},
                {"code": 3000, "text": "제3조(시험) 시험을 한다.", "paras": [{"no": 1, "text": "① 시험을 한다.", "items": []}]},
                {"code": 4000, "text": "제4조(시험) 시험을 한다.", "paras": [{"no": 1, "text": "① 시험을 한다.", "items": []}]}
            ]
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let ck = Checker::new(vec![law], "20260101".into());
        let dir = std::env::temp_dir().join(format!("klaw_detc_24m_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |name: &str, jumun: &str| {
            let path = dir.join(name);
            let xml = format!(
                "<DetcService><사건번호>2024헌바24</사건번호><종국일자>20240601</종국일자>\
                 <주문><p>{jumun}</p></주문></DetcService>"
            );
            std::fs::write(&path, xml).unwrap();
            detc_file(&ck, path.to_str().unwrap(), "20260101")
                .unwrap()
                .faults
        };
        let msgs = |fs: &[Obj]| {
            fs.iter()
                .filter_map(|f| f.get("msg").and_then(|v| v.as_str()).map(str::to_string))
                .collect::<Vec<_>>()
        };
        // 합헌 뒤 위헌 (이슈 예시 형태): 위헌 대상만 남는다.
        let f = run(
            "a.xml",
            "시험법 제1조는 헌법에 위반되지 아니한다 하더라도 같은 법 제2조는 헌법에 위반된다.",
        );
        assert_eq!(f.len(), 1, "{:?}", msgs(&f));
        assert!(msgs(&f)[0].contains("제2조"), "{:?}", msgs(&f));
        // 위헌 뒤 합헌: 순서가 바뀌어도 위헌 대상이 사라지지 않는다.
        let f = run(
            "b.xml",
            "시험법 제3조는 헌법에 위반된다 하더라도 같은 법 제4조는 헌법에 위반되지 아니한다.",
        );
        assert_eq!(f.len(), 1, "{:?}", msgs(&f));
        assert!(msgs(&f)[0].contains("제3조"), "{:?}", msgs(&f));
        // 연결 어미 `아니하나`: 합헌 대상이 위헌 결함으로 새지 않는다.
        let f = run(
            "c.xml",
            "시험법 제1조는 헌법에 위반되지 아니하나 같은 법 제2조는 헌법에 위반된다.",
        );
        assert_eq!(f.len(), 1, "{:?}", msgs(&f));
        assert!(msgs(&f)[0].contains("제2조"), "{:?}", msgs(&f));
        // 연결 어미 `위반되나`: 위헌 대상이 합헌으로 사라지지 않는다.
        let f = run(
            "d.xml",
            "시험법 제3조는 헌법에 위반되나 같은 법 제4조는 헌법에 위반되지 아니한다.",
        );
        assert_eq!(f.len(), 1, "{:?}", msgs(&f));
        assert!(msgs(&f)[0].contains("제3조"), "{:?}", msgs(&f));
        // 음성 대조: 합헌 단독은 결함이 없고, 위헌 단독 문장의 복수 대상은 모두 남는다.
        assert!(run("e.xml", "시험법 제1조는 헌법에 위반되지 아니한다.").is_empty());
        let f = run("f.xml", "시험법 제1조, 같은 법 제2조는 헌법에 위반된다.");
        assert_eq!(f.len(), 2, "{:?}", msgs(&f));
        // 헌법불합치 뒤 위헌: 시한이 뒤 절에 있어도 불합치 대상의 시한으로 읽힌다.
        let f = run(
            "g.xml",
            "시험법 제1조는 헌법에 합치되지 아니한다 하더라도 2025년 12월 31일까지 개선입법을 하여야 하고, 같은 법 제2조는 헌법에 위반된다.",
        );
        assert_eq!(f.len(), 2, "{:?}", msgs(&f));
        assert!(
            f.iter()
                .any(|x| x["ruling"] == "헌법불합치" && x["deadline"] == "20251231"),
            "{f:?}"
        );
        assert!(f.iter().any(|x| x["ruling"] == "위헌"), "{f:?}");
        // 한정합헌 뒤 위헌, 위헌선언불가 뒤 위헌도 절 판정을 각각 지킨다.
        let f = run(
            "h.xml",
            "시험법 제1조는 일정하게 해석하는 한 헌법에 위반되지 아니한다 하더라도 같은 법 제2조는 헌법에 위반된다.",
        );
        assert_eq!(f.len(), 1, "{:?}", msgs(&f));
        assert!(msgs(&f)[0].contains("제2조"), "{:?}", msgs(&f));
        let f = run(
            "i.xml",
            "시험법 제1조는 헌법에 위반된다고 선언할 수 없으나 같은 법 제2조는 헌법에 위반된다.",
        );
        assert_eq!(f.len(), 1, "{:?}", msgs(&f));
        assert!(msgs(&f)[0].contains("제2조"), "{:?}", msgs(&f));
        // 세 절 혼합: 가운데 위헌만 남고, 위헌이 둘인 혼합은 둘 다 남는다.
        let f = run(
            "j.xml",
            "시험법 제1조는 헌법에 위반되지 아니하나 같은 법 제2조는 헌법에 위반되나 같은 법 제3조는 헌법에 위반되지 아니한다.",
        );
        assert_eq!(f.len(), 1, "{:?}", msgs(&f));
        assert!(msgs(&f)[0].contains("제2조"), "{:?}", msgs(&f));
        let f = run(
            "k.xml",
            "시험법 제1조는 헌법에 위반되나 같은 법 제2조는 헌법에 위반되지 아니하나 같은 법 제3조는 헌법에 위반된다.",
        );
        assert_eq!(f.len(), 2, "{:?}", msgs(&f));
        // 시한·잠정 적용이 `다만` 뒤 위헌 절에 실려도 앞선 불합치에 이어진다.
        let f = run(
            "l.xml",
            "시험법 제1조는 헌법에 합치되지 아니한다. 다만 2025년 12월 31일까지 계속 적용하고, 같은 법 제2조는 헌법에 위반된다.",
        );
        assert_eq!(f.len(), 2, "{:?}", msgs(&f));
        assert!(
            f.iter().any(|x| x["ruling"] == "헌법불합치"
                && x["deadline"] == "20251231"
                && x["interim"] == "계속적용"),
            "{f:?}"
        );
        // `같은 법` 표지 없는 맨몸 조도 같은 문장 앞 절 법령으로 귀속된다.
        // 이슈 예시 그대로의 문형과 위헌→위헌 회귀를 고정한다.
        let f = run(
            "m.xml",
            "시험법 제1조는 헌법에 위반되지 아니한다 하더라도 제2조는 헌법에 위반된다.",
        );
        assert_eq!(f.len(), 1, "{:?}", msgs(&f));
        assert!(msgs(&f)[0].contains("제2조"), "{:?}", msgs(&f));
        let f = run(
            "n.xml",
            "시험법 제1조는 헌법에 위반된다 하더라도 제2조는 헌법에 위반된다.",
        );
        assert_eq!(f.len(), 2, "{:?}", msgs(&f));
        let f = run(
            "o.xml",
            "시험법 제1조는 헌법에 위반되지 아니하나 제2조는 헌법에 위반되나 제3조는 헌법에 위반되지 아니한다.",
        );
        assert_eq!(f.len(), 1, "{:?}", msgs(&f));
        assert!(msgs(&f)[0].contains("제2조"), "{:?}", msgs(&f));
        // 쉼표 없는 시한 문구는 문장 분리로 처리되지 않아 시한 이어주기가 필요하다.
        let f = run(
            "p.xml",
            "시험법 제1조는 헌법에 합치되지 아니한다. 2025년 12월 31일까지 개선입법을 하여야 하고 같은 법 제2조는 헌법에 위반된다.",
        );
        assert_eq!(f.len(), 2, "{:?}", msgs(&f));
        assert!(
            f.iter()
                .any(|x| x["ruling"] == "헌법불합치" && x["deadline"] == "20251231"),
            "{f:?}"
        );
        // 한정위헌 대조: 뒤 위헌 절만 결함이 되고 합헌 절과는 섞이지 않는다.
        let f = run(
            "q.xml",
            "시험법 제1조는 일정하게 해석하는 한 헌법에 위반된다 하더라도 같은 법 제2조는 헌법에 위반된다.",
        );
        assert_eq!(f.len(), 1, "{:?}", msgs(&f));
        assert!(msgs(&f)[0].contains("제2조"), "{:?}", msgs(&f));
        assert!(run(
            "r.xml",
            "시험법 제1조는 일정하게 해석하는 한 헌법에 위반된다 하더라도 같은 법 제2조는 헌법에 위반되지 아니한다.",
        )
        .is_empty());
        // 상속은 같은 문장 앞 절이 문맥을 세웠을 때만 한다. 새 문장 첫 절이
        // 맨몸이면 둘째 절이 이전 문장 법령을 물려받지 않는다.
        let f = run(
            "s.xml",
            "시험법 제1조는 헌법에 위반된다. 제2조는 헌법에 위반되지 아니한다 하더라도 제3조는 헌법에 위반된다.",
        );
        assert_eq!(f.len(), 1, "{:?}", msgs(&f));
        assert!(msgs(&f)[0].contains("제1조"), "{:?}", msgs(&f));
        let f = run(
            "t.xml",
            "시험법 제1조는 헌법에 위반된다. 같은 법 제2조는 헌법에 위반되지 아니한다 하더라도 제3조는 헌법에 위반된다.",
        );
        assert_eq!(f.len(), 2, "{:?}", msgs(&f));
        // 잠정 적용 문구는 한정위헌·위헌선언불가 절에서 앞선 불합치로 전이하지
        // 않고, 합헌 절에서는 전이한다.
        let base = "시험법 제1조는 헌법에 합치되지 아니한다. 2025년 12월 31일까지 개선입법을 하여야 한다. ";
        let f = run(
            "u.xml",
            &format!("{base}같은 법 제2조는 일정하게 해석하는 한 헌법에 위반되나 계속 적용된다."),
        );
        assert_eq!(f.len(), 1, "{:?}", msgs(&f));
        assert_eq!(f[0]["interim"], "", "{f:?}");
        let f = run(
            "v.xml",
            &format!("{base}같은 법 제2조는 헌법에 위반된다고 선언할 수 없으나 계속 적용된다."),
        );
        assert_eq!(f.len(), 1, "{:?}", msgs(&f));
        assert_eq!(f[0]["interim"], "", "{f:?}");
        let f = run(
            "w.xml",
            &format!("{base}같은 법 제2조는 헌법에 위반되지 아니하나 계속 적용된다."),
        );
        assert_eq!(f.len(), 1, "{:?}", msgs(&f));
        assert_eq!(f[0]["interim"], "계속적용", "{f:?}");
        // 위헌 절의 `같은 법` 표지도 문맥을 세워 뒤 맨몸 절이 상속한다.
        let f = run(
            "x.xml",
            "시험법 제1조는 헌법에 위반된다. 같은 법 제2조는 헌법에 위반된다 하더라도 제3조는 헌법에 위반된다.",
        );
        assert_eq!(f.len(), 3, "{:?}", msgs(&f));
        // 한정합헌 절의 잠정 적용 문구도 앞선 불합치로 전이한다.
        let f = run(
            "y.xml",
            &format!(
                "{base}같은 법 제2조는 일정하게 해석하는 한 헌법에 위반되지 아니하나 계속 적용된다."
            ),
        );
        assert_eq!(f.len(), 1, "{:?}", msgs(&f));
        assert_eq!(f[0]["interim"], "계속적용", "{f:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_ref_supports_geo_through_heo_mok_without_index_error() {
        let mut arts = IndexMap::new();
        arts.insert(
            Code::S(1000),
            vec![Art {
                deleted: false,
                aeff: "20260101".into(),
                paras: vec![Para {
                    no: Code::S(1),
                    deleted: false,
                    items: vec![Item {
                        no: Code::S(1000),
                        subs: vec![
                            Sub {
                                no: Code::S(1),
                                deleted: false,
                            },
                            Sub {
                                no: Code::S(15),
                                deleted: false,
                            },
                        ], // 가, 거
                        deleted: false,
                    }],
                }],
                amend: String::new(),
                body: String::new(),
                note_detc_cases: vec![],
            }],
        );
        let law = Law {
            id: "L621".into(),
            name: "목시험법".into(),
            context: false,
            leff: "20260101".into(),
            have: HashSet::new(),
            annex_unsure: false,
            annex_known: true,
            arts,
            add: None,
            signals: vec![],
            periods: vec![],
            expiries: vec![],
            base_date: String::new(),
            doc: None,
            doc_date: String::new(),
            reg_date: String::new(),
            old_version: false,
            eff_digits: "20260101".into(),
            kind: String::new(),
            mst: String::new(),
            effective_raw: String::new(),
            doc_date_raw: String::new(),
            prom_date: String::new(),
        };
        let ck = Checker::new(vec![law], "20260101".into());
        let mk_ref = |mok: i64, q: &str| {
            obj(vec![
                ("src", s("L621")),
                ("src_name", s("목시험법")),
                ("src_art", Value::from(1000)),
                ("src_para", Value::from(1)),
                ("src_item", Value::from(0)),
                ("dst", s("L621")),
                ("dst_name", s("목시험법")),
                ("dst_art", Value::from(1000)),
                ("dst_para", Value::from(1)),
                ("dst_item", Value::from(1000)),
                ("dst_mok", Value::from(mok)),
                ("quote", s(q)),
            ])
        };
        let mut r_ok = mk_ref(15, "제1조제1항제1호거목");
        let out_ok = ck.check_ref(&mut r_ok, false).unwrap();
        assert!(out_ok.ok);
        assert!(out_ok.fault.is_none());

        let mut r_miss = mk_ref(28, "제1조제1항제1호허목");
        let out_miss = ck.check_ref(&mut r_miss, false).unwrap();
        assert!(!out_miss.ok);
        let f = out_miss.fault.expect("expected danglingMok for 허목");
        assert_eq!(f.get("kind").and_then(|v| v.as_str()), Some("danglingMok"));
        assert!(f
            .get("msg")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .contains("허목"));
    }

    #[test]
    fn check_ref_reports_deleted_item_and_deleted_mok_633() {
        // #633: 삭제된 호·목 인용은 ok로 통과하지 않고 deletedItem / deletedMok 결함으로 보고되어야 한다
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "L633",
            "name": "삭제호목시험법",
            "effective": "20260101",
            "articles": [{
                "code": 1000,
                "deleted": false,
                "paras": [{
                    "no": 1,
                    "deleted": false,
                    "items": [
                        {
                            "no": 1000,
                            "text": "1. 삭제 <2025. 1. 1.>",
                            "subs": []
                        },
                        {
                            "no": 2000,
                            "text": "2. 살아있는 호",
                            "subs": [
                                {"no": 1, "text": "가. 삭제 <2025. 1. 1.>"},
                                {"no": 2, "text": "나. 살아있는 목"}
                            ]
                        }
                    ]
                }]
            }]
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let ck = Checker::new(vec![law], "20260101".into());
        let mk_ref = |item: i64, mok: i64, q: &str| {
            obj(vec![
                ("src", s("L633")),
                ("src_name", s("삭제호목시험법")),
                ("src_art", Value::from(1000)),
                ("src_para", Value::from(1)),
                ("src_item", Value::from(0)),
                ("dst", s("L633")),
                ("dst_name", s("삭제호목시험법")),
                ("dst_art", Value::from(1000)),
                ("dst_para", Value::from(1)),
                ("dst_item", Value::from(item)),
                ("dst_mok", Value::from(mok)),
                ("quote", s(q)),
            ])
        };

        let mut r_del_item = mk_ref(1000, 0, "제1조제1항제1호");
        let o1 = ck.check_ref(&mut r_del_item, false).unwrap();
        assert!(!o1.ok);
        assert_eq!(
            o1.fault
                .as_ref()
                .and_then(|f| f.get("kind"))
                .and_then(|v| v.as_str()),
            Some("deletedItem")
        );

        let mut r_del_mok = mk_ref(2000, 1, "제1조제1항제2호가목");
        let o2 = ck.check_ref(&mut r_del_mok, false).unwrap();
        assert!(!o2.ok);
        assert_eq!(
            o2.fault
                .as_ref()
                .and_then(|f| f.get("kind"))
                .and_then(|v| v.as_str()),
            Some("deletedMok")
        );

        let mut r_live_mok = mk_ref(2000, 2, "제1조제1항제2호나목");
        let o3 = ck.check_ref(&mut r_live_mok, false).unwrap();
        assert!(o3.ok && o3.fault.is_none());
    }

    #[test]
    fn issue24_unnumbered_single_para_as_para1_resolves() {
        // #24: 항 번호가 매겨지지 않은 단일 항 조문(항 번호 0 하나)을 제1항으로
        // 인용하면 조문에 그 항이 있으므로 해소한다. 번호가 있는 단일 항을 다른
        // 번호로 부르거나, 없는 호·목을 붙이거나, 삭제된 항을 부르는 경우는
        // 종전대로 결함이다 (INV-10 양·음성 대조).
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "L24P",
            "name": "단일항시험법",
            "effective": "20260101",
            "articles": [
                {
                    "code": 5000,
                    "deleted": false,
                    "text": "제5조(번호 없는 단일 항) 이 법에서 사용하는 용어의 뜻은 다음과 같다.",
                    "paras": [{
                        "no": 0,
                        "deleted": false,
                        "items": [
                            {
                                "no": 1000,
                                "text": "1. 호 하나",
                                "subs": [{"no": 1, "text": "가. 목 하나"}]
                            },
                            {"no": 2000, "text": "2. 호 둘", "subs": []}
                        ]
                    }]
                },
                {
                    "code": 6000,
                    "deleted": false,
                    "text": "제6조(번호 있는 단일 항) 번호 있는 항 하나.",
                    "paras": [{"no": 2, "deleted": false, "items": []}]
                },
                {
                    "code": 7000,
                    "deleted": false,
                    "text": "제7조(두 항) 항 둘.",
                    "paras": [
                        {"no": 1, "deleted": false, "items": []},
                        {"no": 2, "deleted": false, "items": []}
                    ]
                },
                {
                    "code": 8000,
                    "deleted": false,
                    "text": "제8조(삭제된 무번호 단일 항) 삭제됨.",
                    "paras": [{"no": 0, "deleted": true, "items": []}]
                },
                {
                    "code": 9000,
                    "deleted": false,
                    "text": "제9조(첫 항 무번호) 뒤 항은 번호가 있다.",
                    "paras": [
                        {"no": 0, "deleted": false, "items": []},
                        {"no": 2, "deleted": false, "items": []}
                    ]
                }
            ]
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let ck = Checker::new(vec![law], "20260101".into());
        let mk_ref = |art: i64, para: i64, item: i64, mok: i64| -> Obj {
            obj(vec![
                ("src", s("L24P")),
                ("src_name", s("단일항시험법")),
                ("src_art", Value::from(5000)),
                ("src_para", Value::from(0)),
                ("src_item", Value::from(0)),
                ("dst", s("L24P")),
                ("dst_name", s("단일항시험법")),
                ("dst_art", Value::from(art)),
                ("dst_para", Value::from(para)),
                ("dst_item", Value::from(item)),
                ("dst_mok", Value::from(mok)),
                ("quote", s("제5조제1항")),
            ])
        };
        let check =
            |art: i64, para: i64, item: i64, mok: i64| -> (bool, Option<(String, String)>) {
                let mut r = mk_ref(art, para, item, mok);
                let out = ck.check_ref(&mut r, false).unwrap();
                let f = out.fault.map(|f| {
                    (
                        f.get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        f.get("msg")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    )
                });
                (out.ok, f)
            };

        // 양성: 번호 없는 단일 항을 제1항으로 인용(항만·호·호+목)하면 해소된다.
        for (item, mok, label) in [
            (0, 0, "항만"),
            (1000, 0, "호"),
            (1000, 1, "호·목"),
            (2000, 0, "둘째 호"),
        ] {
            let (ok, f) = check(5000, 1, item, mok);
            assert!(
                ok && f.is_none(),
                "{label} 인용이 해소되어야 함: ok={ok}, fault={f:?}"
            );
        }

        // 음성: 제2항은 그 조문에 없다 → danglingPara 유지.
        let (ok, f) = check(5000, 2, 0, 0);
        assert!(!ok);
        let (kind, msg) = f.expect("제2항은 결함이어야 함");
        assert_eq!(kind, "danglingPara");
        assert!(msg.contains("제2항이 없다 (항 1개)"), "{msg}");

        // 음성: 제1항에 없는 호·목을 붙이면 해소로 접히지 않는다.
        let (ok, f) = check(5000, 1, 3000, 0);
        assert!(!ok);
        assert_eq!(f.expect("없는 호").0, "danglingItem");
        let (ok, f) = check(5000, 1, 1000, 2);
        assert!(!ok);
        assert_eq!(f.expect("없는 목").0, "danglingMok");

        // 음성: 번호가 있는 단일 항(제2항 하나)을 제1항으로 부르면 danglingPara 유지.
        let (ok, f) = check(6000, 1, 0, 0);
        assert!(!ok);
        assert_eq!(f.expect("번호 있는 단일 항").0, "danglingPara");

        // 대조: 번호가 있는 항이 여럿인 조의 제1항·제2항 해소와 제3항 결함은 그대로다.
        assert_eq!(check(7000, 1, 0, 0), (true, None));
        assert_eq!(check(7000, 2, 0, 0), (true, None));
        let (ok, f) = check(7000, 3, 0, 0);
        assert!(!ok);
        assert_eq!(f.expect("제3항").0, "danglingPara");

        // 삭제된 번호 없는 단일 항을 제1항으로 부르면 삭제 결함으로 드러난다.
        let (ok, f) = check(8000, 1, 0, 0);
        assert!(!ok);
        assert_eq!(f.expect("삭제된 단일 항").0, "deletedPara");

        // 첫 항만 무번호이고 뒤 항이 제2항부터 매겨진 조문도 무번호 첫 항이
        // 제1항이다 (전용 대조는 아래 issue24_unnumbered_first_para_* 시험).
        assert_eq!(check(9000, 1, 0, 0), (true, None));
        assert_eq!(check(9000, 2, 0, 0), (true, None));
    }

    #[test]
    fn issue24_unnumbered_first_para_as_para1_and_range_interior_deleted() {
        // #24 오탐 수정: ① 첫 항만 번호 표지가 없고 뒤 항이 ②부터 매겨진
        // 조문의 무번호 첫 항은 제1항이다. ② 범위 인용(`range` 표시가 붙은
        // 중간 단위)의 내부 삭제 조·항·호·목은 결함이 아니지만, 끝점·실체
        // 인용의 삭제와 중간 단위 부재(dangling)는 결함을 유지한다
        // (INV-10 양·음성 대조).
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "L24R",
            "name": "범위삭제시험법",
            "effective": "20260101",
            "articles": [
                {
                    "code": 5000,
                    "deleted": false,
                    "text": "제5조(첫 항 무번호) 첫 항 본문.",
                    "paras": [
                        {"no": 0, "deleted": false, "items": [
                            {"no": 1000, "text": "1. 호 하나", "subs": []}
                        ]},
                        {"no": 2, "deleted": false, "items": []},
                        {"no": 3, "deleted": true, "items": []},
                        {"no": 4, "deleted": false, "items": [
                            {"no": 1000, "text": "1. 살아있는 호", "subs": [
                                {"no": 1, "text": "가. 살아있는 목"},
                                {"no": 2, "text": "나. 삭제된 목", "deleted": true},
                                {"no": 3, "text": "다. 살아있는 목"}
                            ]},
                            {"no": 2000, "text": "2. 삭제된 호", "deleted": true, "subs": []},
                            {"no": 3000, "text": "3. 살아있는 호", "subs": []}
                        ]}
                    ]
                },
                {
                    "code": 6000,
                    "deleted": true,
                    "text": "제6조 삭제 <2025. 1. 1.>",
                    "paras": [{"no": 1, "deleted": true, "items": []}]
                },
                {
                    "code": 7000,
                    "deleted": false,
                    "text": "제7조(도입부+번호 항) 도입부.",
                    "paras": [
                        {"no": 0, "deleted": false, "items": [
                            {"no": 1000, "text": "1. 도입부 호", "subs": []}
                        ]},
                        {"no": 1, "deleted": false, "items": []},
                        {"no": 2, "deleted": false, "items": []}
                    ]
                },
                {
                    "code": 8000,
                    "deleted": false,
                    "text": "제8조(무번호 항 둘) 본문.",
                    "paras": [
                        {"no": 0, "deleted": false, "items": []},
                        {"no": 0, "deleted": false, "items": []}
                    ]
                },
                {
                    "code": 9000,
                    "deleted": false,
                    "text": "제9조(삭제된 무번호 첫 항) 삭제됨.",
                    "paras": [
                        {"no": 0, "deleted": true, "items": []},
                        {"no": 2, "deleted": false, "items": []}
                    ]
                }
            ]
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let ck = Checker::new(vec![law], "20260101".into());
        // (ok, fault kind, status, status_note)
        let check = |art: i64, para: i64, item: i64, mok: i64, range: bool| {
            let mut pairs = vec![
                ("src", s("L24R")),
                ("src_name", s("범위삭제시험법")),
                ("src_art", Value::from(5000)),
                ("src_para", Value::from(0)),
                ("src_item", Value::from(0)),
                ("dst", s("L24R")),
                ("dst_name", s("범위삭제시험법")),
                ("dst_art", Value::from(art)),
                ("dst_para", Value::from(para)),
                ("dst_item", Value::from(item)),
                ("dst_mok", Value::from(mok)),
                ("quote", s("인용")),
            ];
            if range {
                pairs.push(("range", Value::Bool(true)));
            }
            let mut r = obj(pairs);
            let out = ck.check_ref(&mut r, false).unwrap();
            (
                out.ok,
                out.fault
                    .as_ref()
                    .and_then(|f| f.get("kind"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                r.get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                r.get("status_note")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            )
        };

        // 양성 ①: 무번호 첫 항을 제1항(호 포함)으로, 번호 항을 그대로 해소한다.
        assert_eq!(check(5000, 1, 0, 0, false), (true, None, "ok".into(), None));
        assert_eq!(
            check(5000, 1, 1000, 0, false),
            (true, None, "ok".into(), None)
        );
        assert_eq!(check(5000, 2, 0, 0, false), (true, None, "ok".into(), None));
        // 음성 ①: 없는 항·호는 그대로 결함이고, 삭제된 제3항 실체 인용도 결함이다.
        assert_eq!(
            check(5000, 5, 0, 0, false).1.as_deref(),
            Some("danglingPara")
        );
        assert_eq!(
            check(5000, 1, 2000, 0, false).1.as_deref(),
            Some("danglingItem")
        );
        assert_eq!(
            check(5000, 3, 0, 0, false).1.as_deref(),
            Some("deletedPara")
        );
        // 음성 ①: 번호 있는 제1항이 따로 있으면 앞 무번호 항(도입부)의 호를
        // 제1항 호로 접지 않는다. 무번호 항이 둘이면 제1항으로 보지 않는다.
        assert_eq!(check(7000, 1, 0, 0, false), (true, None, "ok".into(), None));
        assert_eq!(
            check(7000, 1, 1000, 0, false).1.as_deref(),
            Some("danglingItem")
        );
        assert_eq!(
            check(8000, 1, 0, 0, false).1.as_deref(),
            Some("danglingPara")
        );
        // 삭제된 무번호 첫 항은 제1항으로 보되 deletedPara 로 드러난다.
        assert_eq!(
            check(9000, 1, 0, 0, false).1.as_deref(),
            Some("deletedPara")
        );
        assert_eq!(check(9000, 2, 0, 0, false), (true, None, "ok".into(), None));

        // 양성 ②: 범위 중간 단위인 삭제 항·호·목·조는 결함이 아니다.
        // 실체 해소가 아니므로 ok 플래그(위임 수신)는 서지 않는다.
        for (art, para, item, mok, label) in [
            (5000, 3, 0, 0, "범위 중간 삭제 항"),
            (5000, 4, 2000, 0, "범위 중간 삭제 호"),
            (5000, 4, 1000, 2, "범위 중간 삭제 목"),
            (6000, 0, 0, 0, "범위 중간 삭제 조"),
        ] {
            let (ok, kind, status, note) = check(art, para, item, mok, true);
            assert_eq!(
                (ok, kind, status.as_str(), note.as_deref()),
                (false, None, "ok", Some("rangeInteriorDeleted")),
                "{label}"
            );
        }
        // 음성 ②: 같은 삭제 단위라도 범위 표시가 없으면(끝점·실체 인용)
        // 결함을 유지한다.
        for (art, para, item, mok, want) in [
            (5000, 3, 0, 0, "deletedPara"),
            (5000, 4, 2000, 0, "deletedItem"),
            (5000, 4, 1000, 2, "deletedMok"),
            (6000, 0, 0, 0, "deletedArticle"),
        ] {
            assert_eq!(check(art, para, item, mok, false).1.as_deref(), Some(want));
        }
        // 음성 ②: 범위 중간 단위가 아예 없으면 dangling 결함을 유지한다.
        assert_eq!(
            check(5000, 9, 0, 0, true).1.as_deref(),
            Some("danglingPara")
        );
        assert_eq!(
            check(5000, 4, 9000, 0, true).1.as_deref(),
            Some("danglingItem")
        );
        assert_eq!(
            check(99000, 0, 0, 0, true).1.as_deref(),
            Some("danglingArticle")
        );
    }

    #[test]
    fn issue24_deleted_para_item_mok_citation_stays_deleted_para() {
        // #24 후속: 항 번호 없는 단일 항 조문의 제1항 인용 해소(#206)가 삭제된 항의
        // 호·목 인용까지 해소로 접지 않는지 고정한다. 삭제된 항(무번호 단일 항·번호
        // 항)은 호·목을 함께 인용해도 등급 A deletedPara 로 남고(status=fault),
        // 살아있는 항 아래의 삭제된 호·목만 deletedItem·deletedMok 으로 드러난다
        // (INV-10 양·음성 대조).
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "L24D",
            "name": "삭제항호목시험법",
            "effective": "20260101",
            "articles": [
                {
                    "code": 5000,
                    "deleted": false,
                    "text": "제5조(번호 없는 단일 항) 살아있는 무번호 단일 항.",
                    "paras": [{
                        "no": 0,
                        "deleted": false,
                        "items": [
                            {
                                "no": 1000,
                                "text": "1. 살아있는 호",
                                "subs": [
                                    {"no": 1, "text": "가. 살아있는 목"},
                                    {"no": 2, "text": "나. 삭제된 목", "deleted": true}
                                ]
                            },
                            {
                                "no": 2000,
                                "text": "2. 삭제된 호",
                                "deleted": true,
                                "subs": [{"no": 1, "text": "가. 살아있는 목"}]
                            }
                        ]
                    }]
                },
                {
                    "code": 8000,
                    "deleted": false,
                    "text": "제8조(삭제된 무번호 단일 항) 삭제된 항 아래 살아있는 호·목.",
                    "paras": [{
                        "no": 0,
                        "deleted": true,
                        "items": [
                            {
                                "no": 1000,
                                "text": "1. 살아있는 호",
                                "subs": [{"no": 1, "text": "가. 살아있는 목"}]
                            },
                            {"no": 2000, "text": "2. 살아있는 호 둘", "subs": []}
                        ]
                    }]
                },
                {
                    "code": 9000,
                    "deleted": false,
                    "text": "제9조(삭제된 번호 항) 제1항이 삭제된 조문.",
                    "paras": [{
                        "no": 1,
                        "deleted": true,
                        "items": [{
                            "no": 1000,
                            "text": "1. 살아있는 호",
                            "subs": [{"no": 1, "text": "가. 살아있는 목"}]
                        }]
                    }]
                }
            ]
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let ck = Checker::new(vec![law], "20260101".into());
        type Fault = (String, String, String); // grade, kind, msg
        let check = |art: i64, para: i64, item: i64, mok: i64| -> (bool, Option<Fault>) {
            let mut r = obj(vec![
                ("src", s("L24D")),
                ("src_name", s("삭제항호목시험법")),
                ("src_art", Value::from(5000)),
                ("src_para", Value::from(0)),
                ("src_item", Value::from(0)),
                ("dst", s("L24D")),
                ("dst_name", s("삭제항호목시험법")),
                ("dst_art", Value::from(art)),
                ("dst_para", Value::from(para)),
                ("dst_item", Value::from(item)),
                ("dst_mok", Value::from(mok)),
                ("quote", s("제5조제1항")),
            ]);
            let out = ck.check_ref(&mut r, false).unwrap();
            let f = out.fault.map(|f| {
                let field = |k: &str| f.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                (field("grade"), field("kind"), field("msg"))
            });
            (out.ok, f)
        };

        // 양성 대조: 살아있는 무번호 단일 항은 제1항·호·목 인용이 해소된다.
        assert_eq!(check(5000, 1, 0, 0), (true, None));
        assert_eq!(check(5000, 1, 1000, 0), (true, None));
        assert_eq!(check(5000, 1, 1000, 1), (true, None));

        // 음성 대조: 살아있는 항 아래의 삭제된 목·호는 종전대로 deletedMok·deletedItem.
        let (ok, f) = check(5000, 1, 1000, 2);
        assert!(!ok);
        let (grade, kind, _) = f.expect("삭제된 목");
        assert_eq!((grade.as_str(), kind.as_str()), ("A", "deletedMok"));
        let (ok, f) = check(5000, 1, 2000, 0);
        assert!(!ok);
        let (grade, kind, _) = f.expect("삭제된 호");
        assert_eq!((grade.as_str(), kind.as_str()), ("A", "deletedItem"));
        // 삭제된 호에 목을 붙여도 deletedItem 이 먼저다.
        let (ok, f) = check(5000, 1, 2000, 1);
        assert!(!ok);
        let (grade, kind, _) = f.expect("삭제된 호+목");
        assert_eq!((grade.as_str(), kind.as_str()), ("A", "deletedItem"));

        // 핵심 고정: 삭제된 항의 호·목 인용은 해소되지 않고 등급 A deletedPara 로 남는다.
        for (art, para, item, mok, label) in [
            (8000, 1, 0, 0, "삭제 무번호 단일 항만"),
            (8000, 1, 1000, 0, "삭제 무번호 단일 항·호"),
            (8000, 1, 1000, 1, "삭제 무번호 단일 항·호·목"),
            (8000, 1, 2000, 0, "삭제 무번호 단일 항·둘째 호"),
            (9000, 1, 0, 0, "삭제된 제1항만"),
            (9000, 1, 1000, 0, "삭제된 제1항·호"),
            (9000, 1, 1000, 1, "삭제된 제1항·호·목"),
        ] {
            let (ok, f) = check(art, para, item, mok);
            assert!(!ok, "{label}: 삭제된 항은 해소되면 안 됨");
            let (grade, kind, msg) = f.expect(label);
            assert_eq!(
                (grade.as_str(), kind.as_str()),
                ("A", "deletedPara"),
                "{label}: msg={msg}"
            );
            assert!(
                msg.contains(&format!("제{}조 제1항은 삭제되었다", art / 1000)),
                "{label}: msg={msg}"
            );
        }
    }

    #[test]
    fn issue24_deleted_article_and_all_deleted_para_citation_boundary() {
        // #24 후속(#210 검증 후속): 삭제된 조문·항을 조 단위(dst_para=0, 호·목 없음)로
        // 인용했을 때의 경계를 고정한다(INV-10 양성·음성 대조).
        //  - 조 자체가 삭제된 조문(deleted: true)은 조 단위 인용이든 제1항 인용이든
        //    등급 A deletedArticle 이다(해소로 접히지 않는다).
        //  - 조문은 살아 있고(deleted: false) 항만 전부 삭제된 조문은 조 단위 인용이
        //    현행 해소(ok)이고, 항을 짚으면 등급 A deletedPara 다. 조 단위 인용을
        //    결함으로 볼지 하는 명세는 미확정(#24/INV-10)이므로 현행 동작만 고정한다.
        //  - 항이 아예 없는 본문 조문(항 0개)은 조 단위 인용이 해소되고 제1항 인용은
        //    danglingPara 다(항 전부 삭제와 구분).
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "L24A",
            "name": "삭제조문시험법",
            "effective": "20260101",
            "articles": [
                {
                    "code": 5000,
                    "deleted": false,
                    "text": "제5조(번호 없는 단일 항) 살아있는 무번호 단일 항.",
                    "paras": [{
                        "no": 0,
                        "deleted": false,
                        "items": [
                            {
                                "no": 1000,
                                "text": "1. 살아있는 호",
                                "subs": [{"no": 1, "text": "가. 살아있는 목"}]
                            },
                            {"no": 2000, "text": "2. 살아있는 호 둘", "subs": []}
                        ]
                    }]
                },
                {
                    "code": 6000,
                    "deleted": true,
                    "text": "제6조(삭제) 삭제된 조문.",
                    "paras": []
                },
                {
                    "code": 6002,
                    "deleted": true,
                    "text": "제6조의2(삭제) 삭제된 조문.",
                    "paras": [{"no": 1, "deleted": true, "items": []}]
                },
                {
                    "code": 7000,
                    "deleted": false,
                    "text": "제7조(삭제된 번호 항) 제1항이 삭제된 조문.",
                    "paras": [{
                        "no": 1,
                        "deleted": true,
                        "items": [{
                            "no": 1000,
                            "text": "1. 살아있는 호",
                            "subs": [{"no": 1, "text": "가. 살아있는 목"}]
                        }]
                    }]
                },
                {
                    "code": 8000,
                    "deleted": false,
                    "text": "제8조(삭제된 무번호 단일 항) 삭제된 항 아래 살아있는 호·목.",
                    "paras": [{
                        "no": 0,
                        "deleted": true,
                        "items": [
                            {
                                "no": 1000,
                                "text": "1. 살아있는 호",
                                "subs": [{"no": 1, "text": "가. 살아있는 목"}]
                            },
                            {"no": 2000, "text": "2. 살아있는 호 둘", "subs": []}
                        ]
                    }]
                },
                {
                    "code": 9000,
                    "deleted": false,
                    "text": "제9조(삭제된 두 항) 항 둘 다 삭제된 조문.",
                    "paras": [
                        {"no": 1, "deleted": true, "items": []},
                        {"no": 2, "deleted": true, "items": []}
                    ]
                },
                {
                    "code": 9500,
                    "deleted": false,
                    "text": "제95조(항 없음) 항 없는 본문 조문.",
                    "paras": []
                },
                {
                    "code": 9600,
                    "deleted": false,
                    "text": "제96조(살아있는 번호 항) 제1항 살아있음.",
                    "paras": [{"no": 1, "deleted": false, "items": []}]
                }
            ]
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let ck = Checker::new(vec![law], "20260101".into());
        type Fault = (String, String, String); // grade, kind, msg
        let check = |art: i64, para: i64, item: i64, mok: i64| -> (bool, Option<Fault>) {
            let mut r = obj(vec![
                ("src", s("L24A")),
                ("src_name", s("삭제조문시험법")),
                ("src_art", Value::from(5000)),
                ("src_para", Value::from(0)),
                ("src_item", Value::from(0)),
                ("dst", s("L24A")),
                ("dst_name", s("삭제조문시험법")),
                ("dst_art", Value::from(art)),
                ("dst_para", Value::from(para)),
                ("dst_item", Value::from(item)),
                ("dst_mok", Value::from(mok)),
                ("quote", s("제5조")),
            ]);
            let out = ck.check_ref(&mut r, false).unwrap();
            let f = out.fault.map(|f| {
                let field = |k: &str| f.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                (field("grade"), field("kind"), field("msg"))
            });
            (out.ok, f)
        };

        // 양성 대조: 살아있는 조문은 조 단위·항 단위 인용이 모두 해소된다.
        assert_eq!(check(9600, 0, 0, 0), (true, None));
        assert_eq!(check(9600, 1, 0, 0), (true, None));
        assert_eq!(check(5000, 0, 0, 0), (true, None));
        assert_eq!(check(5000, 1, 0, 0), (true, None));
        assert_eq!(check(5000, 1, 1000, 0), (true, None));

        // 음성 대조: 조 자체가 삭제된 조문(deleted: true)은 조 단위 인용(제1항 없음)도
        // 제1항 인용도 해소되지 않고 등급 A deletedArticle 이다.
        for (art, para, label) in [
            (6000, 0, "삭제된 조문 조 단위"),
            (6000, 1, "삭제된 조문 제1항"),
            (6002, 0, "삭제된 가지번호 조문 조 단위"),
            (6002, 1, "삭제된 가지번호 조문 제1항"),
        ] {
            let (ok, f) = check(art, para, 0, 0);
            assert!(!ok, "{label}: 삭제된 조문은 해소되면 안 됨");
            let (grade, kind, msg) = f.expect(label);
            assert_eq!(
                (grade.as_str(), kind.as_str()),
                ("A", "deletedArticle"),
                "{label}: msg={msg}"
            );
            let al = if art == 6000 {
                "제6조"
            } else {
                "제6조의2"
            };
            assert!(
                msg.contains(&format!("「삭제조문시험법」 {al}는 삭제되었다")),
                "{label}: msg={msg}"
            );
        }

        // 경계 고정: 조문 자체는 살아 있고(deleted: false) 항이 전부 삭제된 조문은
        // 조 단위 인용(dst_para=0, 호·목 없음)이 현행 해소(ok)다.
        for (art, label) in [
            (7000, "삭제된 번호 항 조문 조 단위"),
            (8000, "삭제된 무번호 단일 항 조문 조 단위"),
            (9000, "두 항 모두 삭제된 조문 조 단위"),
        ] {
            let (ok, f) = check(art, 0, 0, 0);
            assert!(ok, "{label}: 현행 조 단위 인용은 해소(ok) — fault={f:?}");
            assert!(f.is_none(), "{label}: fault 없음");
        }
        // 같은 조문이라도 항을 짚으면 등급 A deletedPara 로 남는다.
        for (art, para, label) in [
            (7000, 1, "삭제된 번호 항"),
            (8000, 1, "삭제된 무번호 단일 항"),
            (9000, 1, "두 항 모두 삭제 — 제1항"),
            (9000, 2, "두 항 모두 삭제 — 제2항"),
        ] {
            let (ok, f) = check(art, para, 0, 0);
            assert!(!ok, "{label}: 삭제된 항은 해소되면 안 됨");
            let (grade, kind, msg) = f.expect(label);
            assert_eq!(
                (grade.as_str(), kind.as_str()),
                ("A", "deletedPara"),
                "{label}: msg={msg}"
            );
        }
        // 삭제된 항 아래 호를 짚어도 deletedPara 가 먼저다(#210 고정과 같은 우선순위).
        let (ok, f) = check(8000, 1, 1000, 0);
        assert!(!ok);
        assert_eq!(f.expect("삭제 항·호").1, "deletedPara");
        // 없는 제2항은 danglingPara — 메시지는 상수 문구 전체를 그대로 단정한다.
        let (ok, f) = check(7000, 2, 0, 0);
        assert!(!ok);
        let (_, kind, msg) = f.expect("없는 제2항");
        assert_eq!(kind, "danglingPara");
        assert_eq!(msg, "제7조에는 제2항이 없다 (항 1개)", "{msg}");

        // 대조: 항이 아예 없는 본문 조문(paras: [])은 조 단위 인용이 해소되고
        // 제1항 인용은 danglingPara 다 — "항 전부 삭제"와 구분한다.
        assert_eq!(check(9500, 0, 0, 0), (true, None));
        let (ok, f) = check(9500, 1, 0, 0);
        assert!(!ok);
        let (_, kind, msg) = f.expect("항 0개 조문 제1항");
        assert_eq!(kind, "danglingPara");
        assert_eq!(
            msg,
            format!("{}에는 제1항이 없다 (항 0개)", artlabel(&Code::S(9500)))
        );
    }

    #[test]
    fn issue24_dangling_article_absent_and_empty_arm_pinned() {
        // #216 검증 validNB-1 후속: danglingArticle 두 분기 — 조문 코드가 법령 조문 표에
        // 아예 없는 분기(arts == None)와 표에 있으나 사본이 0개인 분기(arts == Some(&[])) —
        // 를 직접 고정한다. #216 의 기존 시험은 deletedArticle/deletedPara/danglingPara 만
        // 단정했고 이 두 분기는 직접 겨냥되지 않았다(INV-10 양·음성 대조).
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "L24B",
            "name": "없는조문시험법",
            "effective": "20260101",
            "articles": [
                {
                    "code": 1000,
                    "deleted": false,
                    "text": "제1조(목적) 살아있는 조문.",
                    "paras": [{"no": 1, "deleted": false, "items": []}]
                }
            ]
        }))
        .unwrap();
        let mut law = compact_law(law_in, "20260101", false).unwrap();
        // compact_law 는 조문마다 사본을 하나 이상 넣으므로 빈 Vec 항목은 산출되지
        // 않지만, 적재·캐시 경로의 같은 모양을 match 분기에서 직접 고정한다.
        law.arts.insert(Code::S(9000), Vec::new());
        let ck = Checker::new(vec![law], "20260101".into());
        type Fault = (String, String, String); // grade, kind, msg
        let check = |art: i64| -> (bool, Option<Fault>) {
            let mut r = obj(vec![
                ("src", s("L24B")),
                ("src_name", s("없는조문시험법")),
                ("src_art", Value::from(1000)),
                ("src_para", Value::from(0)),
                ("src_item", Value::from(0)),
                ("dst", s("L24B")),
                ("dst_name", s("없는조문시험법")),
                ("dst_art", Value::from(art)),
                ("dst_para", Value::from(0)),
                ("dst_item", Value::from(0)),
                ("dst_mok", Value::from(0)),
                ("quote", s("제1조")),
            ]);
            let out = ck.check_ref(&mut r, false).unwrap();
            let f = out.fault.map(|f| {
                let field = |k: &str| f.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                (field("grade"), field("kind"), field("msg"))
            });
            (out.ok, f)
        };

        // 양성 대조: 살아있는 제1조 인용은 해소된다.
        assert_eq!(check(1000), (true, None));

        // 음성 대조: 두 danglingArticle 분기 모두 등급 A·kind danglingArticle·같은 메시지다.
        for (art, al, label) in [
            (9000, "제9조", "표에 있으나 사본 0개(빈 Vec)"),
            (77000, "제77조", "표에 아예 없는 조문"),
        ] {
            let (ok, f) = check(art);
            assert!(!ok, "{label}: 없는 조문은 해소되면 안 됨");
            let (grade, kind, msg) = f.expect(label);
            assert_eq!(
                (grade.as_str(), kind.as_str()),
                ("A", "danglingArticle"),
                "{label}: msg={msg}"
            );
            assert_eq!(msg, format!("「없는조문시험법」 {al}는 없다"), "{label}");
        }
    }

    #[test]
    fn issue232_fault_message_constants_single_source_pinned() {
        // #232 검증 validNB-1 후속: 결함 메시지 문구를 상수 한 곳에서만 렌더링한다.
        // copySplit 3분기는 check_ref 로 도달할 수 없다 — 인용 단위가 살아있는 사본이
        // 하나라도 있으면 art_matches 가 먼저 true 를 돌려주고(None 으로 해소), 사본이
        // 전부 삭제됐으면 deletedArticle/danglingItem 이 먼저 잡는다. 그래서 통합
        // 경로가 아니라 순수함수 단위로 문구를 고정한다(INV-10 양·음성 대조).
        //
        // 양성 대조: 세 헬퍼가 상수를 정확히 채워 렌더한다.
        assert_eq!(
            dangling_article_msg("법령", "제3조"),
            "「법령」 제3조는 없다"
        );
        assert_eq!(
            dangling_para_msg("법령", &Code::S(2), 1),
            "법령에는 제2항이 없다 (항 1개)"
        );
        assert_eq!(
            copy_split_msg("제3조"),
            "제3조의 같은 번호 사본이 여럿이고 항·호·목 조건을 한 사본이 모두 만족하지 않는다"
        );

        // 음성 대조: 문구 상수가 소스에 한 번만 등장한다. 호출부가 리터럴을 재인라인
        // 하면 이 단정이 깨진다 — "두 번째 사이트가 조용히 갈라진다"는 회귀를 막는다.
        const SRC: &str = include_str!("lib.rs");
        for lit in [
            DANGLING_PARA_MSG_FMT,
            DANGLING_ARTICLE_MSG_FMT,
            COPY_SPLIT_MSG_FMT,
        ] {
            assert_eq!(
                SRC.matches(lit).count(),
                1,
                "문구 상수가 한 곳이 아니다(재인라인 회귀): {lit}"
            );
        }
    }

    #[test]
    fn issue232_fill_msg_single_pass_no_cascade() {
        // #232 검증 반례 프로브: 치환값 안에 다른 플레이스홀더가 있어도 2차 치환하지
        // 않는다. 사슬식 replace 는 값의 "{b}" 를 이어서 "X" 로 바꿔버린다.
        let filled = fill_msg(
            "{a}|{b}",
            &[("a", "{b}".to_string()), ("b", "X".to_string())],
        );
        assert_eq!(filled, "{b}|X");
        // 알 수 없는 키·닫는 중괄호 없음·플레이스홀더 없음은 그대로 남긴다.
        assert_eq!(fill_msg("{z}", &[("a", "X".to_string())]), "{z}");
        assert_eq!(fill_msg("a{b", &[("b", "X".to_string())]), "a{b");
        assert_eq!(fill_msg("no placeholder", &[]), "no placeholder");
    }

    #[test]
    fn check_basis_date_wrapped_err_and_duplicate_law_dedup() {
        // 1) 기준일 유효 달력 검증
        assert_eq!(parse_basis_date("").unwrap(), "");
        assert_eq!(parse_basis_date("20260228").unwrap(), "20260228");
        assert_eq!(parse_basis_date("2024-02-29").unwrap(), "20240229");
        assert!(parse_basis_date("20260230").is_err());
        assert!(parse_basis_date("20261301").is_err());
        assert!(parse_basis_date("2026").is_err());
        assert!(parse_basis_date("not-a-date").is_err());
        assert!(d8_tuple("20260230").is_none());
        assert!(d8_tuple("20260228").is_some());

        // 2) wrapped err 무시 금지
        let w_ok: Wrapped = serde_json::from_str(r#"{"law":null,"err":null}"#).unwrap();
        assert!(w_ok.err_message().is_none());
        let w_err: Wrapped =
            serde_json::from_str(r#"{"law":null,"err":"XML parse error"}"#).unwrap();
        assert_eq!(w_err.err_message().as_deref(), Some("XML parse error"));

        // 3) 동일 ID 중복 법령 이중 계수·중복 결함 방지(비문맥 우선)
        let mut arts = IndexMap::new();
        arts.insert(
            Code::S(1000),
            vec![
                Art {
                    deleted: false,
                    aeff: String::new(),
                    paras: vec![],
                    amend: String::new(),
                    body: String::new(),
                    note_detc_cases: vec![],
                },
                Art {
                    deleted: false,
                    aeff: String::new(),
                    paras: vec![],
                    amend: String::new(),
                    body: String::new(),
                    note_detc_cases: vec![],
                },
            ],
        );
        let mk = |ctx: bool, a: IndexMap<Code, Vec<Art>>| Law {
            id: "DUP1".into(),
            name: "중복시험법".into(),
            context: ctx,
            leff: "20260101".into(),
            have: HashSet::new(),
            annex_unsure: false,
            annex_known: true,
            arts: a,
            add: None,
            signals: vec![],
            periods: vec![],
            expiries: vec![],
            base_date: String::new(),
            doc: None,
            doc_date: String::new(),
            reg_date: String::new(),
            old_version: false,
            eff_digits: "20260101".into(),
            kind: String::new(),
            mst: String::new(),
            effective_raw: String::new(),
            doc_date_raw: String::new(),
            prom_date: String::new(),
        };
        let ck = Checker::new(
            vec![
                mk(true, IndexMap::new()),
                mk(false, arts),
                mk(true, IndexMap::new()),
            ],
            "20260101".into(),
        );
        assert_eq!(ck.laws.len(), 1);
        assert!(!ck.laws[0].context);
        assert_eq!(ck.duplicate_faults().unwrap().len(), 1);
    }

    // 부칙 한 벌을 검사해 (종류:조) 목록으로 돌려준다 (#600)
    fn addendum_fault_keys(name: &str, addendum: &str) -> Vec<String> {
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "ADD600",
            "name": name,
            "effective": "20260101",
            "addendum_date": "20260101",
            "addendum": addendum,
            "articles": [{ "code": 1000, "text": "제1조(목적) 이 법은 시험을 목적으로 한다." }],
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let ck = Checker::new(vec![law], "20260101".into());
        ck.addendum_faults()
            .iter()
            .map(|f| {
                let kind = f.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                let art = f
                    .get("dst_art")
                    .or_else(|| f.get("art"))
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                format!("{kind}:{art}")
            })
            .collect()
    }

    #[test]
    fn addendum_other_law_flag_resets_at_untitled_article_and_addendum_head() {
        // #600: 제1조(다른 법률의 개정) 뒤에 오는 제목 없는 조문(제2조 이 법은 ...)이
        // 타법개정 조문 상태를 끝내지 못하면 뒤따르는 `제99조의 개정규정` 이 침묵한다.
        let untitled = concat!(
            "제1조(다른 법률의 개정) 「타법」 일부를 다음과 같이 개정한다.\n",
            "제2조 이 법은 공포한 날부터 시행한다. 다만, 제99조의 개정규정은 2026년 7월 1일부터 시행하고, ",
            "제1조의 개정규정은 2026년 3월 1일부터 시행하며, 제1조의 개정규정은 2026년 9월 1일부터 시행한다."
        );
        let keys = addendum_fault_keys("부칙누수시험법", untitled);
        assert!(
            keys.iter().any(|k| k == "addendumDangling:99000"),
            "타법개정 조문 뒤 무제목 조문은 타법개정 상태를 끝내야 함: {keys:?}"
        );
        assert!(
            keys.iter().any(|k| k == "addendumDateClash:1000"),
            "제1조의 개정규정에 시행일이 둘 이상이면 충돌로 남아야 함: {keys:?}"
        );

        // 병합된 부칙 문자열에서 새 `부칙 <법률 ...>` 머리 뒤의 제목 없는 조문도 같은 경계다.
        let merged = concat!(
            "제1조(다른 법률의 개정) 「타법」 일부를 다음과 같이 개정한다.\n",
            "부칙 <법률 제20000호, 2026. 1. 1.>\n",
            "제1조 이 법은 공포한 날부터 시행한다. 다만, 제99조의 개정규정은 2026년 7월 1일부터 시행한다."
        );
        let keys = addendum_fault_keys("부칙누수시험법", merged);
        assert!(
            keys.iter().any(|k| k == "addendumDangling:99000"),
            "새 부칙 머리 뒤의 제목 없는 조문도 타법개정 상태를 끝내야 함: {keys:?}"
        );

        // 대조군: 타법개정 조문 안의 개정규정은 여전히 자법 부칙 대상이 아니다.
        let inside_other = concat!(
            "제1조(다른 법률의 개정) ① 「타법」 일부를 다음과 같이 개정한다.\n",
            "제5조 중 \"가\"를 \"나\"로 한다.\n",
            "제7조의 개정규정은 2026년 7월 1일부터 시행한다."
        );
        let keys = addendum_fault_keys("부칙누수시험법", inside_other);
        assert!(
            !keys.iter().any(|k| k == "addendumDangling:7000"),
            "타법개정 조문 안의 개정규정을 자법 것으로 오인하면 안 됨: {keys:?}"
        );
    }

    /// #24: 타법개정 부칙 머리에 붙는 `(법령명)`의 주인 법령 본문과 대조한다.
    /// 붙어 있는 법령(타법개정 대상 법령)의 본문에서 찾아 addendumDangling을 내면 오탐이다.
    #[test]
    fn issue24_addendum_head_owner_law_attributes_dangling_check() {
        let mk = |id: &str, name: &str, addendum: &str, arts: &[i64]| -> serde_json::Value {
            let articles: Vec<serde_json::Value> = arts
                .iter()
                .map(|c| serde_json::json!({"code": c, "text": format!("제{}조 시험.", c / 1000)}))
                .collect();
            serde_json::json!({
                "id": id,
                "name": name,
                "effective": "20260101",
                "addendum_date": "20251001",
                "addendum": addendum,
                "articles": articles,
            })
        };
        let mk_ctx = |id: &str, name: &str, arts: &[i64]| -> serde_json::Value {
            let mut v = mk(id, name, "", arts);
            v["context"] = serde_json::json!(true);
            v
        };
        let faults = |laws: Vec<serde_json::Value>| -> Vec<Obj> {
            let laws: Vec<Law> = laws
                .into_iter()
                .map(|v| {
                    compact_law(serde_json::from_value(v).unwrap(), "20260101", false).unwrap()
                })
                .collect();
            let ck = Checker::new(laws, "20260101".into());
            ck.addendum_faults()
                .into_iter()
                .filter(|f| f.get("kind").and_then(|v| v.as_str()) == Some("addendumDangling"))
                .collect()
        };
        let triples = |fs: &[Obj]| -> Vec<(String, String, String)> {
            fs.iter()
                .map(|f| {
                    (
                        f.get("law")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        f.get("dst")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        f.get("dst_art").map(|v| v.to_string()).unwrap_or_default(),
                    )
                })
                .collect()
        };
        // 타법개정 부칙: 머리에 개정 법령명 `(정부조직법)`이 붙고, 개정규정 인용은 그 법의 조문이다.
        let other_add = concat!(
            "부칙 <법률 제21065호, 2025. 10. 1.> (정부조직법) ",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 제19조제4항 및 제23조의 개정규정은 2026년 1월 2일부터 시행한다. ",
            "제7조(다른 법률의 개정) ① 대상시험법 일부를 다음과 같이 개정한다. ",
            "제1조 중 \"가\"를 \"나\"로 한다."
        );
        // 양성: 인용된 조문(제19조·제23조)이 주인 법령(정부조직법) 본문에 있으면 결함이 아니다.
        let fs = faults(vec![
            mk("L24TGT", "대상시험법", other_add, &[1000]),
            mk("L24GOV", "정부조직법", "", &[19000, 23000]),
        ]);
        assert!(
            fs.is_empty(),
            "타법개정 부칙의 인용은 주인 법령 본문에서 대조해야 함: {:?}",
            triples(&fs)
        );

        // 대조군: 머리의 `부 칙`처럼 칙 앞에 칸이 있어도 같은 머리로 읽는다.
        let spaced_head = other_add.replacen("부칙 <", "부 칙 <", 1);
        let fs = faults(vec![
            mk("L24TGT", "대상시험법", &spaced_head, &[1000]),
            mk("L24GOV", "정부조직법", "", &[19000, 23000]),
        ]);
        assert!(
            fs.is_empty(),
            "`부 칙` 머리도 주인 법령으로 귀속해야 함: {:?}",
            triples(&fs)
        );

        // 음성 1: 주인 법령(정부조직법) 본문에 없는 조(제23조)는 주인 법령을 대상으로 결함이다.
        let fs = faults(vec![
            mk("L24TGT", "대상시험법", other_add, &[1000]),
            mk("L24GOV", "정부조직법", "", &[19000]),
        ]);
        assert_eq!(
            triples(&fs),
            vec![(
                "L24TGT".to_string(),
                "L24GOV".to_string(),
                "23000".to_string()
            )],
            "주인 법령에 없는 개정규정만 주인 법령을 대상으로 결함이어야 함"
        );
        assert_eq!(
            fs[0].get("dst_name").and_then(|v| v.as_str()),
            Some("정부조직법")
        );
        assert_eq!(
            fs[0].get("msg").and_then(|v| v.as_str()),
            Some("최근 부칙(20251001)이 가리키는 「정부조직법」 제23조의 개정규정이 본문에 없다")
        );

        // 음성 2 (대조군): 부칙 머리에 다른 법령명이 없는 자법 부칙은 종전대로 자기 본문과 대조한다.
        let own_add = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 제19조의 개정규정은 2026년 1월 2일부터 시행한다."
        );
        let fs = faults(vec![
            mk("L24OWN", "대상시험법", own_add, &[1000]),
            mk("L24GOV", "정부조직법", "", &[19000, 23000]),
        ]);
        assert_eq!(
            triples(&fs),
            vec![(
                "L24OWN".to_string(),
                "L24OWN".to_string(),
                "19000".to_string()
            )],
            "자법 부칙의 없는 조문은 계속 자기 법을 대상으로 결함이어야 함"
        );
        assert_eq!(
            fs[0].get("dst_name"),
            None,
            "자법 부칙 결함에 dst_name이 붙으면 안 됨"
        );
        assert_eq!(
            fs[0].get("msg").and_then(|v| v.as_str()),
            Some("최근 부칙(20251001)이 가리키는 제19조의 개정규정이 본문에 없다")
        );

        // 음성 3: 머리의 괄호 법령명이 자기 이름과 같으면(공백 정규화 포함) 자법 부칙이다.
        let self_named = concat!(
            "부칙 <법률 제1호, 2025. 10. 1.> (대상 시험법) ",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 제19조의 개정규정은 2026년 1월 2일부터 시행한다."
        );
        let fs = faults(vec![
            mk("L24OWN", "대상시험법", self_named, &[1000]),
            mk("L24GOV", "정부조직법", "", &[19000, 23000]),
        ]);
        assert_eq!(
            triples(&fs),
            vec![(
                "L24OWN".to_string(),
                "L24OWN".to_string(),
                "19000".to_string()
            )],
            "괄호 법령명이 자기 이름이면 자기 본문과 대조해야 함"
        );
        assert_eq!(
            fs[0].get("dst_name"),
            None,
            "자기 이름의 괄호는 타법 귀속이 아니다"
        );

        // 주인 법령명에 공백이 있어도 이름을 정규화해 찾고 그 본문과 대조한다.
        let spaced_owner = other_add.replacen("(정부조직법)", "(공공 시험 법)", 1);
        let fs = faults(vec![
            mk("L24TGT", "대상시험법", &spaced_owner, &[1000]),
            mk("L24GOV", "공공시험법", "", &[19000]),
        ]);
        assert_eq!(
            triples(&fs),
            vec![(
                "L24TGT".to_string(),
                "L24GOV".to_string(),
                "23000".to_string()
            )],
            "공백 있는 주인 법령명도 정규화해 찾아야 함"
        );

        // 음성 4: 주인 법령이 입력에 없으면 자기 본문과 대조한 결함을 내지 않는다(귀속 불가).
        let fs = faults(vec![mk("L24TGT", "대상시험법", other_add, &[1000])]);
        assert!(
            fs.is_empty(),
            "주인 법령이 입력에 없으면 자법 본문을 대상으로 결함을 내면 안 됨: {:?}",
            triples(&fs)
        );
        // 주인 법령이 문맥 전용 뼈대로만 있어도 본문 대조 근거가 아니다.
        let fs = faults(vec![
            mk("L24TGT", "대상시험법", other_add, &[1000]),
            mk_ctx("L24GOV", "정부조직법", &[19000]),
        ]);
        assert!(
            fs.is_empty(),
            "문맥 전용 주인 법령은 귀속 본문이 아님: {:?}",
            triples(&fs)
        );

        // 캐시 왕복(to_cached→from_cached)에서도 부칙 주인이 보존되어야 한다.
        let round: Vec<Law> = vec![
            compact_law(
                serde_json::from_value(mk("L24TGT", "대상시험법", other_add, &[1000])).unwrap(),
                "20260101",
                false,
            )
            .unwrap(),
            compact_law(
                serde_json::from_value(mk("L24GOV", "정부조직법", "", &[19000, 23000])).unwrap(),
                "20260101",
                false,
            )
            .unwrap(),
        ]
        .into_iter()
        .map(|l| Law::from_cached(l.to_cached()))
        .collect();
        let ck = Checker::new(round, "20260101".into());
        assert!(
            ck.addendum_faults()
                .iter()
                .all(|f| f.get("kind").and_then(|v| v.as_str()) != Some("addendumDangling")),
            "캐시 왕복 뒤에도 부칙 주인 귀속이 보존되어야 함"
        );
        // 구 캐시의 CachedAddendum에는 owner 칸이 없다(기본값 None = 자법 부칙).
        let old_cache: CachedAddendum =
            serde_json::from_str(r#"{"date_str":"","refs":[],"quotes":[],"dates":[]}"#).unwrap();
        assert!(old_cache.owner.is_none(), "구 캐시는 owner 없이 읽혀야 함");
    }

    /// 일괄개정 부칙 열거와 타법 개정법률 명시 열거는 자법 조문으로 오인하지 않는다.
    ///
    /// 합성 픽스처다. 양성: (1) 머리 주인 법령이 붙은 일괄개정 부칙의 가·나 목
    /// 열거, (2) 자법 부칙 시행일 열거에서 `법률 제N호 ○○법 일부개정법률
    /// 제X조…의 개정규정`처럼 타법 개정법률을 명시한 열거는 자법 본문에 그 조가
    /// 없어도 addendumDangling이 아니다. 음성 대조: 같은 열거에서 개정법률의
    /// 주인 이름이 자법 이름과 같거나, 주인 표지 없이 자법 부칙이 없는 조의
    /// 개정규정을 가리키면 결함이 그대로 남는다(INV-10).
    #[test]
    fn addendum_bulk_enumeration_and_explicit_other_amendment_act_are_not_own_dangling() {
        // 양성 1: 일괄개정 부칙 가·나 목 열거(주인 법령 조문 열거).
        let bulk = concat!(
            "부칙 <법률 제20002호, 2025. 10. 1.> (주인시험법) ",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 다음 각 목의 개정규정은 2026년 1월 2일부터 시행한다. ",
            "가. 제19조제4항, 제23조 및 제30조의 개정규정 ",
            "나. 제12조제2항 및 제22조의 개정규정(주무장관에 관한 부분으로 한정한다)"
        );
        let keys = addendum_fault_keys("대상시험법", bulk);
        assert!(
            keys.is_empty(),
            "일괄개정 부칙 열거를 자법 조문으로 오인하면 안 됨: {keys:?}"
        );

        // 양성 2: 자법 부칙이 타법 개정법률을 명시해 그 개정규정을 열거한다.
        let explicit_other = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 다음 각 호의 사항은 2027년 1월 1일부터 시행한다. ",
            "1. 법률 제20001호 타법기본법 일부개정법률 제22조 및 제23조의2의 개정규정에 관한 사항 ",
            "2. 법률 제20001호 타법기본법 일부개정법률 법 제24조의 개정규정에 관한 사항"
        );
        let keys = addendum_fault_keys("대상시험법", explicit_other);
        assert!(
            keys.is_empty(),
            "타법 개정법률 명시 열거를 자법 조문으로 오인하면 안 됨: {keys:?}"
        );

        // 음성 1: 개정법률 주인 이름이 자법과 같으면 자법 본문과 대조한다.
        let explicit_own = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 법률 제1호 대상시험법 일부개정법률 제19조의 개정규정은 ",
            "2026년 1월 2일부터 시행한다."
        );
        let keys = addendum_fault_keys("대상시험법", explicit_own);
        assert_eq!(
            keys,
            vec!["addendumDangling:19000".to_string()],
            "자법 개정법률 명시 열거의 없는 조는 결함으로 남아야 함: {keys:?}"
        );

        // 양성 3: `법률 제N호` 없이 타법 개정법률만 명시해도 자법 조문이 아니다.
        let explicit_other_bare = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 타법기본법 일부개정법률 제22조의 개정규정에 관한 사항은 ",
            "2027년 1월 1일부터 시행한다."
        );
        let keys = addendum_fault_keys("대상시험법", explicit_other_bare);
        assert!(
            keys.is_empty(),
            "법률 제호 없는 타법 개정법률 명시도 자법 조문이 아님: {keys:?}"
        );

        // 음성 2: 자법 이름과 가운뎃점만 다른 주인 표기는 자법 개정법률이다.
        let explicit_own_middot = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 법률 제1호 대상시험법 일부개정법률 제19조의 개정규정은 ",
            "2026년 1월 2일부터 시행한다."
        );
        let keys = addendum_fault_keys("대상ㆍ시험법", explicit_own_middot);
        assert_eq!(
            keys,
            vec!["addendumDangling:19000".to_string()],
            "가운뎃점만 다른 자법 이름 표기는 제외하면 안 됨: {keys:?}"
        );

        // 음성 3: 주인 표지 없는 자법 부칙의 없는 조 개정규정은 그대로 결함이다.
        let own = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 제19조의 개정규정은 2026년 1월 2일부터 시행한다."
        );
        let keys = addendum_fault_keys("대상시험법", own);
        assert_eq!(
            keys,
            vec!["addendumDangling:19000".to_string()],
            "자법 부칙 진짜 dangling은 유지되어야 함: {keys:?}"
        );

        // NB1 양성·음성 쌍: `…에 관한 법률` 형태와 모든 개정·법령명 접미사를 허용하고 자법 일치는 거부한다.
        for (other_name, amend_sfx) in [
            ("합성계획 및 이용에 관한 법률", "일부개정법률"),
            ("합성계획 및 이용에 관한 법률", "전부개정법률"),
            ("타법기본법", "전부개정법률"),
            ("타법시행령", "일부개정령"),
            ("타법시행령", "전부개정령"),
            ("타법시행규칙", "일부개정규칙"),
            ("타법시행규칙", "전부개정규칙"),
            ("타법시행조례", "일부개정조례"),
            ("타법시행조례", "전부개정조례"),
        ] {
            let txt = format!(
                "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, {other_name} {amend_sfx} 제22조의 개정규정은 2027년 1월 1일부터 시행한다."
            );
            let keys = addendum_fault_keys("대상시험법", &txt);
            assert!(
                keys.is_empty(),
                "{other_name} {amend_sfx} 명시는 자법 조문이 아님: {keys:?}"
            );
        }
        let own_beopryul = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 합성계획 및 이용에 관한 법률 일부개정법률 제22조의 개정규정은 ",
            "2027년 1월 1일부터 시행한다."
        );
        assert_eq!(
            addendum_fault_keys("합성계획 및 이용에 관한 법률", own_beopryul),
            vec!["addendumDangling:22000".to_string()],
            "`법률`로 끝나는 자법 개정법률은 제외하면 안 됨"
        );

        // NB2 음성: 개정 접미사(`일부개정법률` 등)가 없는 무인용 법령명 뒤 인용은 제외하지 않는다.
        let missing_amend_sfx = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 타법기본법 제19조의 개정규정은 2026년 1월 2일부터 시행한다."
        );
        assert_eq!(
            addendum_fault_keys("대상시험법", missing_amend_sfx),
            vec!["addendumDangling:19000".to_string()],
            "개정법률 접미사 없는 인용은 제외하면 안 됨"
        );

        // NB3 양성·음성 쌍: 후보 길이 80자 상한(공포번호 분리 포함) 경계를 고정한다.
        let cand_80 = format!("{}법", "가".repeat(79));
        let decree_80 = format!("{}령", "가".repeat(79));
        let cand_81 = format!("{}법", "가".repeat(80));
        assert_eq!(cand_80.chars().count(), 80);
        assert_eq!(cand_81.chars().count(), 81);
        for ok_txt in [
            format!("제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, {cand_80} 일부개정법률 제22조의 개정규정은 2027년 1월 1일부터 시행한다."),
            format!("제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 법률 제20001호 {cand_80} 일부개정법률 제22조의 개정규정은 2027년 1월 1일부터 시행한다."),
            format!("제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 대통령령 제30001호 {decree_80} 일부개정령 제22조의 개정규정은 2027년 1월 1일부터 시행한다."),
        ] {
            let keys = addendum_fault_keys("대상시험법", &ok_txt);
            assert!(keys.is_empty(), "80자 후보(공포번호 분리 후)는 타법으로 인정되어야 함: {keys:?}");
        }
        for over_txt in [
            format!("제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, {cand_81} 일부개정법률 제19조의 개정규정은 2026년 1월 2일부터 시행한다."),
            format!("제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 법률 제20001호 {cand_81} 일부개정법률 제19조의 개정규정은 2026년 1월 2일부터 시행한다."),
        ] {
            assert_eq!(
                addendum_fault_keys("대상시험법", &over_txt),
                vec!["addendumDangling:19000".to_string()],
                "81자 초과 후보는 제외하면 안 됨"
            );
        }

        // NB4 음성: 후보가 빈 문자열이거나 법령명 꼴(`법/법률/령/규칙/조례`)로 끝나지 않으면 제외하지 않는다.
        for non_statute in [
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 이 규정의 일부개정법률 제19조의 개정규정은 2026년 1월 2일부터 시행한다.",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 일부개정법률 제19조의 개정규정은 2026년 1월 2일부터 시행한다.",
        ] {
            assert_eq!(
                addendum_fault_keys("대상시험법", non_statute),
                vec!["addendumDangling:19000".to_string()],
                "비법령 형태 후보는 제외하면 안 됨: {non_statute}"
            );
        }

        // NB5 양성·음성 쌍: 부분문자열 비대칭 방향 고정.
        // 타법명이 자법명의 진부분문자열이면 타법으로 제외하되, 후보가 자법명을 포함하면(과소 제외·INV-05 보호) 결함을 유지한다.
        let sub_other = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 대상시험법 일부개정법률 제22조의 개정규정은 2027년 1월 1일부터 시행한다."
        );
        assert!(
            addendum_fault_keys("대상시험특별법", sub_other).is_empty(),
            "타법명이 자법명의 진부분문자열이면 타법으로 제외되어야 함"
        );
        assert_eq!(
            addendum_fault_keys("시험법", sub_other),
            vec!["addendumDangling:22000".to_string()],
            "후보가 자법명을 부분문자열로 포함하면 보수적으로 결함을 유지해야 함"
        );
        let qualified_own = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 종전의 대상시험법 일부개정법률 제19조의 개정규정은 2026년 1월 2일부터 시행한다."
        );
        assert_eq!(
            addendum_fault_keys("대상시험법", qualified_own),
            vec!["addendumDangling:19000".to_string()],
            "수식어가 붙은 자법 개정법률 구절은 제외하면 안 됨(INV-05)"
        );

        // NB6 음성·양성 쌍: `이 법`·`본법` 등 자법 지시어는 제외하지 않고, `같은 법`(앞선 타법 지칭)은 제외한다.
        for (self_ref, amend_sfx) in [
            ("이 법", "일부개정법률"),
            ("이 법률", "일부개정법률"),
            ("이 영", "일부개정령"),
            ("이 규칙", "일부개정규칙"),
            ("이 조례", "일부개정조례"),
            ("본법", "일부개정법률"),
            ("본령", "일부개정령"),
            ("본규칙", "일부개정규칙"),
            ("본조례", "일부개정조례"),
        ] {
            let txt = format!(
                "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, {self_ref} {amend_sfx} 제19조의 개정규정은 2026년 1월 2일부터 시행한다."
            );
            assert_eq!(
                addendum_fault_keys("대상시험법", &txt),
                vec!["addendumDangling:19000".to_string()],
                "자법 지시어 `{self_ref}`는 타법 명시로 제외하면 안 됨"
            );
        }
        let same_act_backref = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 같은 법 일부개정법률 제22조의 개정규정은 2027년 1월 1일부터 시행한다."
        );
        assert!(
            addendum_fault_keys("대상시험법", same_act_backref).is_empty(),
            "`같은 법 일부개정법률` 되받기는 제외 유지되어야 함"
        );

        // NB7 양성·음성 혼합 열거: 앞 호의 `법률 제N호 자법명`이 뒤따르는 번호 없는 타법 호로 번지지 않는다.
        let mixed_enum = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 다음 각 호의 사항은 2027년 1월 1일부터 시행한다. ",
            "1. 법률 제1호 대상시험법 일부개정법률 제22조의 개정규정에 관한 사항 ",
            "2. 타법기본법 일부개정법률 제24조의 개정규정에 관한 사항"
        );
        assert_eq!(
            addendum_fault_keys("대상시험법", mixed_enum),
            vec!["addendumDangling:22000".to_string()],
            "1호 자법 결함(22000)만 남고 2호 타법(24000)은 제외되어야 함"
        );
        let mixed_enum_rev = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 다음 각 호의 사항은 2027년 1월 1일부터 시행한다. ",
            "1. 타법기본법 일부개정법률 제22조의 개정규정에 관한 사항 ",
            "2. 법률 제1호 대상시험법 일부개정법률 제24조의 개정규정에 관한 사항"
        );
        assert_eq!(
            addendum_fault_keys("대상시험법", mixed_enum_rev),
            vec!["addendumDangling:24000".to_string()],
            "역순 혼합 열거에서도 2호 자법 결함(24000)만 남아야 함"
        );
    }

    /// #226 validNB2 후속: 목록 밖 자법 지시어와 세미콜론 무번호 열거를
    /// INV-10 양성/음성 쌍으로 고정한다.
    ///
    /// 자법 지시어 목록(`이법`·`본법` 등) 밖에 있는 `본 법률`·`본법률`·`이 법령`·
    /// `이 대통령령` 은 법 형태 가드만 통과해 타법으로 오인되었고, 그 결과 자법
    /// dangling 이 은폐되었다. 또 절 분리 문자에 `;` 가 없어 세미콜론 무번호 열거의
    /// 뒷 항목이 앞 항목의 공포번호(`법률 제1호`)에 오염되어 타법 제외가 누락되었다.
    #[test]
    fn addendum_self_designators_and_semicolon_enumeration_are_not_other_acts() {
        // 음성 1: 목록 밖 자법 지시어는 자법 개정법률로 대조되어
        // 없는 조가 결함으로 남아야 한다(타법으로 오인하면 dangling 이 은폐된다).
        for designator in ["본 법률", "본법률", "이 법령", "이 대통령령"] {
            let txt = format!(
                "제1조(시행일) 이 법은 공포한 날부터 시행한다. \
                 다만, {designator} 일부개정법률 제19조의 개정규정은 \
                 2026년 1월 2일부터 시행한다."
            );
            let keys = addendum_fault_keys("대상시험법", &txt);
            assert_eq!(
                keys,
                vec!["addendumDangling:19000".to_string()],
                "{designator} 지시어를 타법으로 오인하면 자법 dangling 이 은폐된다: {keys:?}"
            );
        }

        // 양성 1: 자법 지시어가 아닌 실제 타법명은 계속 타법으로 제외된다.
        let other_act = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 타법기본법 일부개정법률 제19조의 개정규정은 2027년 1월 1일부터 시행한다."
        );
        let keys = addendum_fault_keys("대상시험법", other_act);
        assert!(
            keys.is_empty(),
            "실제 타법명은 자법으로 대조하면 안 됨: {keys:?}"
        );

        // 음성 2: 개정령 꼬리와 결합한 자법 지시어도 자법이다.
        let own_decree = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 이 대통령령 일부개정령 제19조의 개정규정은 2026년 1월 2일부터 시행한다."
        );
        let keys = addendum_fault_keys("대상시험법", own_decree);
        assert_eq!(
            keys,
            vec!["addendumDangling:19000".to_string()],
            "자법 지시어+일부개정령 조합이 타법으로 오인됐다: {keys:?}"
        );

        // 양성 2: 개정령 꼬리의 실제 타법은 계속 제외된다.
        let other_decree = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 타법시행령 일부개정령 제19조의 개정규정은 2027년 1월 1일부터 시행한다."
        );
        let keys = addendum_fault_keys("대상시험법", other_decree);
        assert!(
            keys.is_empty(),
            "타법 시행령 조합이 자법으로 오인됐다: {keys:?}"
        );

        // 양성 3: 세미콜론 무번호 열거의 타법 항목은 앞 항목 공포번호에 오염되지
        // 않고 제외된다(자법 항목의 없는 조만 남는다).
        let mixed_semi = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 다음 각 호의 사항은 2027년 1월 1일부터 시행한다. ",
            "1. 법률 제1호 대상시험법 일부개정법률 제22조의 개정규정에 관한 사항; ",
            "타법기본법 일부개정법률 제24조의 개정규정에 관한 사항"
        );
        let keys = addendum_fault_keys("대상시험법", mixed_semi);
        assert_eq!(
            keys,
            vec!["addendumDangling:22000".to_string()],
            "세미콜론 뒷 항목의 타법 제외가 누락됐다: {keys:?}"
        );

        // 음성 3: 같은 세미콜론 열거에서 뒷 항목이 자법이므로 결함이 유지된다.
        let own_semi = concat!(
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 다음 각 호의 사항은 2026년 1월 2일부터 시행한다. ",
            "1. 법률 제1호 대상시험법 일부개정법률 제22조의 개정규정에 관한 사항; ",
            "대상시험법 일부개정법률 제24조의 개정규정에 관한 사항"
        );
        let keys = addendum_fault_keys("대상시험법", own_semi);
        assert_eq!(
            keys,
            vec![
                "addendumDangling:22000".to_string(),
                "addendumDangling:24000".to_string()
            ],
            "세미콜론 뒷 항목의 자법 대조가 사라졌다: {keys:?}"
        );
    }

    /// #24 후속: 부칙 머리 `( )` 주인명 추출의 오탐 입력을 단위 테이블로 고정한다.
    ///
    /// `addendum_owner`은 머리 한 줄에서 첫 괄호만 주인명으로 읽고, 괄호가 없거나
    /// 비어 있으면 None(자법 부칙)으로 본다. 이 표는 그 경계를 명시해 정규식이나
    /// 호출부가 다른 입력으로 새지 않게 한다.
    #[test]
    fn addendum_owner_head_reads_only_the_first_parenthesised_name() {
        let table: &[(&str, Option<&str>)] = &[
            // 괄호 주인명이 붙은 정상 머리.
            ("부칙 <법률 제1호> (정부조직법) 제1조", Some("정부조직법")),
            // `부 칙`처럼 칙 앞에 칸이 있어도 같은 머리로 읽는다.
            ("부 칙 <법률 제1호> (정부조직법) 제1조", Some("정부조직법")),
            // 괄호 앞뒤 칸의 유무는 추출에 영향이 없다.
            ("부칙<법률 제1호>(정부조직법) 제1조", Some("정부조직법")),
            // 괄호가 없거나 비어 있으면 자법 부칙이다.
            ("부칙 <법률 제1호> 제1조", None),
            ("부칙 <법률 제1호> () 제1조", None),
            // 괄호 안에 괄호가 또 들어 있으면 매칭이 실패해 자법 부칙으로 읽힌다.
            ("부칙 <법률 제1호> (정부조직법(세법)) 제1조", None),
            // 괄호가 공백뿐이면 주인명 없는 것으로 본다.
            ("부칙 <법률 제1호> (   ) 제1조", None),
            // 법령명이 아닌 괄호(개정 종류·시행일)도 주인명으로 읽힌다.
            ("부칙 <법률 제1호> (전문개정) 제1조", Some("전문개정")),
            (
                "부칙 <법률 제1호> (2025. 10. 1.) 제1조",
                Some("2025. 10. 1."),
            ),
            // 부칙이 여러 벌 붙으면 첫 머리의 괄호만 본다.
            (
                "부칙 <법률 제1호> (가법) 제1조 부칙 <법률 제2호> (나법)",
                Some("가법"),
            ),
            // 부칙 머리가 아닌 줄은 주인명이 없다.
            ("제1조(시행일) 이 법은 공포한 날부터 시행한다.", None),
        ];
        for (text, want) in table {
            assert_eq!(
                addendum_owner(text).as_deref(),
                *want,
                "부칙 머리 주인명 추출이 테이블과 달라짐: {text:?}"
            );
        }

        // 괄호 안 이름의 길이 상한은 80자다. 80자는 읽고 81자는 통째로 버린다.
        let name80 = "나".repeat(80);
        assert_eq!(
            addendum_owner(&format!("부칙 <법률 제1호> ({name80}) 제1조")).as_deref(),
            Some(name80.as_str()),
            "80자 주인명은 읽혀야 함"
        );
        let name81 = "나".repeat(81);
        assert_eq!(
            addendum_owner(&format!("부칙 <법률 제1호> ({name81}) 제1조")).as_deref(),
            None,
            "81자 주인명은 상한을 넘어 버려야 함"
        );
    }

    /// #24 후속: 머리 괄호가 법령명이 아니면(개정 종류·시행일) 그 부칙의 없는 조
    /// 검사 전체가 조용히 스킵된다. 현재 동작을 고정한다 — 괄호 안 문자열이 입력의
    /// 어떤 법령 이름과도 대조되지 않으면 주인 귀속에 실패하고, 그 부칙의 개정규정
    /// 인용은 자법 본문과 대조되지도 않는다.
    #[test]
    fn addendum_non_law_name_head_silences_dangling_check() {
        let dangling = concat!(
            "부칙 <법률 제1호, 2025. 10. 1.> (전문개정) ",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
            "다만, 제19조의 개정규정은 2026년 1월 2일부터 시행한다."
        );
        let keys = addendum_fault_keys("대상시험법", dangling);
        assert!(
            keys.is_empty(),
            "법령명이 아닌 괄호는 주인 귀속에 실패해 없는 조 검사가 스킵된다(현재 동작): {keys:?}"
        );

        // 대조군: 같은 부칙에서 괄호를 빼면 자법 부칙으로 읽혀 결함이 난다.
        let no_paren = dangling.replacen(" (전문개정)", "", 1);
        let keys = addendum_fault_keys("대상시험법", &no_paren);
        assert_eq!(
            keys,
            vec!["addendumDangling:19000".to_string()],
            "괄호가 없으면 같은 인용이 자법 본문과 대조되어야 함: {keys:?}"
        );
    }

    #[test]
    fn addendum_range_over_200_expands_middle_and_dedups_repeated_refs() {
        // #24: 부칙 범위 전개 상한 200을 넘으면 중간 조가 통째로 버려져
        // 본문에 없어도 결함이 나지 않았다. 제2조~제1000조 범위에서는
        // 중간 조(제500조)를 포함해 없는 조 전부가 결함이어야 한다.
        let keys = addendum_fault_keys(
            "범위시험법",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조부터 제1000조까지의 개정규정은 2026년 7월 1일부터 시행한다.",
        );
        assert!(
            keys.iter().any(|k| k == "addendumDangling:500000"),
            "범위 중간 조 제500조 결함이 있어야 함 (총 {}건)",
            keys.len()
        );
        assert_eq!(
            keys.iter()
                .filter(|k| k.starts_with("addendumDangling:"))
                .count(),
            999,
            "제2조부터 제1000조까지 없는 조 999건 전부 결함이어야 함"
        );

        // 같은 조 개정규정이 문장마다 반복돼도 결함은 한 번만 쌓인다.
        let dup = addendum_fault_keys(
            "범위시험법",
            concat!(
                "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제99조의 개정규정은 2026년 7월 1일부터 시행한다. ",
                "제99조의 개정규정은 2026년 7월 1일부터 시행한다."
            ),
        );
        assert_eq!(
            dup.iter()
                .filter(|k| *k == "addendumDangling:99000")
                .count(),
            1,
            "반복 언급된 제99조 결함은 1건이어야 함: {dup:?}"
        );

        // 대조군: 범위 안 조문이 본문에 다 있으면 결함이 없다.
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "ADDRANGE",
            "name": "범위시험법",
            "effective": "20260101",
            "addendum_date": "20260101",
            "addendum": "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제4조부터 제6조까지의 개정규정은 2026년 7월 1일부터 시행한다.",
            "articles": [
                { "code": 4000, "text": "제4조(가) 가." },
                { "code": 5000, "text": "제5조(나) 나." },
                { "code": 6000, "text": "제6조(다) 다." }
            ],
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let ck = Checker::new(vec![law], "20260101".into());
        assert!(
            ck.addendum_faults()
                .iter()
                .all(|f| f.get("kind").and_then(|v| v.as_str()) != Some("addendumDangling")),
            "본문에 있는 범위 조문은 결함이 아니어야 함"
        );

        // 항·호 범위도 상한 200을 넘는 중간 단위 시행일이 전개되어야 한다.
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "ADDRANGE2",
            "name": "범위시험법",
            "effective": "20260101",
            "addendum_date": "20260101",
            "addendum": "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조제1항부터 제500항까지의 개정규정은 2026년 7월 1일부터 시행하고, 제3조제1항제1호부터 제500호까지의 개정규정은 2026년 8월 1일부터 시행한다.",
            "articles": [{ "code": 1000, "text": "제1조(목적) 목적." }],
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let add = law.add.expect("addendum parsed");
        assert!(
            add.dates
                .contains_key(&(Code::S(2000), "250".into(), String::new(), String::new())),
            "항 범위 중간 제250항 시행일이 전개되어야 함"
        );
        assert!(
            add.dates
                .contains_key(&(Code::S(3000), "1".into(), "250".into(), String::new())),
            "호 범위 중간 제250호 시행일이 전개되어야 함"
        );

        // 음성 대조: 전개 상한을 넘는 비현실적 범위는 침묵 절단이 아니라 명시 오류다.
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "ADDRANGE3",
            "name": "범위시험법",
            "effective": "20260101",
            "addendum_date": "20260101",
            "addendum": "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조부터 제20000조까지의 개정규정은 2026년 7월 1일부터 시행한다.",
            "articles": [{ "code": 1000, "text": "제1조(목적) 목적." }],
        }))
        .unwrap();
        assert!(
            compact_law(law_in, "20260101", false).is_err(),
            "상한 초과 범위는 명시 오류로 거부되어야 함"
        );

        // 가지조 끝점 범위도 중간 본조를 전개한다 (적대 리뷰 blk).
        let branch_end = addendum_fault_keys(
            "범위시험법",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조부터 제5조의2까지의 개정규정은 2026년 7월 1일부터 시행한다.",
        );
        for want in [
            "addendumDangling:2000",
            "addendumDangling:3000",
            "addendumDangling:4000",
            "addendumDangling:5000",
            "addendumDangling:5002",
        ] {
            assert!(
                branch_end.iter().any(|k| k == want),
                "가지조 끝점 범위 중간 결함 {want} 누락: {branch_end:?}"
            );
        }
        let branch_start = addendum_fault_keys(
            "범위시험법",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조의2부터 제5조까지의 개정규정은 2026년 7월 1일부터 시행한다.",
        );
        for want in [
            "addendumDangling:2002",
            "addendumDangling:3000",
            "addendumDangling:4000",
            "addendumDangling:5000",
        ] {
            assert!(
                branch_start.iter().any(|k| k == want),
                "가지조 시작 범위 중간 결함 {want} 누락: {branch_start:?}"
            );
        }
        assert!(
            !branch_start.iter().any(|k| k == "addendumDangling:2000"),
            "범위 시작 제2조의2보다 앞인 제2조는 중간이 아니다: {branch_start:?}"
        );

        // 역방향 범위와 가지조 상한 초과도 침묵이 아니라 명시 오류다.
        for bad in [
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제100조부터 제2조까지의 개정규정은 2026년 7월 1일부터 시행한다.",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조의2부터 제20000조의2까지의 개정규정은 2026년 7월 1일부터 시행한다.",
        ] {
            let law_in: LawIn = serde_json::from_value(serde_json::json!({
                "id": "ADDRANGE4",
                "name": "범위시험법",
                "effective": "20260101",
                "addendum_date": "20260101",
                "addendum": bad,
                "articles": [{ "code": 1000, "text": "제1조(목적) 목적." }],
            }))
            .unwrap();
            assert!(
                compact_law(law_in, "20260101", false).is_err(),
                "역방향·가지조 상한 초과 범위는 명시 오류여야 함: {bad}"
            );
        }
    }

    #[test]
    fn addendum_branch_endpoint_and_sub_ranges_expand_or_fail_closed() {
        // #127 B1: 가지조 끝점 범위도 중간 plain 조가 결함으로 드러나야 한다.
        let keys = addendum_fault_keys(
            "범위시험법",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조부터 제5조의2까지의 개정규정은 2026년 7월 1일부터 시행한다.",
        );
        for art in ["2000", "3000", "4000", "5000", "5002"] {
            assert!(
                keys.iter().any(|k| k == &format!("addendumDangling:{art}")),
                "가지조 끝점 범위 중간 조 {art} 결함이 있어야 함: {keys:?}"
            );
        }
        let keys = addendum_fault_keys(
            "범위시험법",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조의2부터 제5조까지의 개정규정은 2026년 7월 1일부터 시행한다.",
        );
        for art in ["2002", "3000", "4000", "5000"] {
            assert!(
                keys.iter().any(|k| k == &format!("addendumDangling:{art}")),
                "가지조 시작 범위 중간 조 {art} 결함이 있어야 함: {keys:?}"
            );
        }

        // 같은 본조 가지 범위 중간 가지조 전개, 없는 제N조의1은 합성하지 않는다.
        let keys = addendum_fault_keys(
            "범위시험법",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제5조의2부터 제5조의5까지의 개정규정은 2026년 7월 1일부터 시행한다.",
        );
        for art in ["5002", "5003", "5004", "5005"] {
            assert!(
                keys.iter().any(|k| k == &format!("addendumDangling:{art}")),
                "같은 본조 가지 범위 중간 {art} 결함이 있어야 함: {keys:?}"
            );
        }
        let keys = addendum_fault_keys(
            "범위시험법",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조부터 제2조의2까지의 개정규정은 2026년 7월 1일부터 시행한다.",
        );
        assert!(
            !keys.iter().any(|k| k == "addendumDangling:2001"),
            "관행상 없는 제2조의1을 합성하면 안 됨: {keys:?}"
        );

        // 대조군 (INV-10): 범위 안 조문이 본문에 다 있으면 결함이 없다.
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "ADDRANGE127",
            "name": "범위시험법",
            "effective": "20260101",
            "addendum_date": "20260101",
            "addendum": "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조부터 제5조의2까지의 개정규정은 2026년 7월 1일부터 시행한다.",
            "articles": [
                { "code": 2000, "text": "제2조(가) 가." },
                { "code": 3000, "text": "제3조(나) 나." },
                { "code": 4000, "text": "제4조(다) 다." },
                { "code": 5000, "text": "제5조(라) 라." },
                { "code": 5002, "text": "제5조의2(마) 마." }
            ],
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let ck = Checker::new(vec![law], "20260101".into());
        assert!(
            ck.addendum_faults()
                .iter()
                .all(|f| f.get("kind").and_then(|v| v.as_str()) != Some("addendumDangling")),
            "본문에 있는 가지조 끝점 범위 조문은 결함이 아니어야 함"
        );

        // #127 N2: 가지호 시작·목 범위·교차 조 항 범위의 중간 시행일 전개.
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "ADDRANGE127B",
            "name": "범위시험법",
            "effective": "20260101",
            "addendum_date": "20260101",
            "addendum": concat!(
                "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
                "다만, 제2조제1항제1호의2부터 제10호까지의 개정규정은 2026년 7월 1일부터 시행하고, ",
                "제3조제1항제1호가목부터 다목까지의 개정규정은 2026년 8월 1일부터 시행하며, ",
                "제4조제1항부터 제7조제2항까지의 개정규정은 2026년 9월 1일부터 시행한다."
            ),
            "articles": [{ "code": 1000, "text": "제1조(목적) 목적." }],
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let add = law.add.expect("addendum parsed");
        for item in ["2", "5", "9"] {
            assert!(
                add.dates
                    .contains_key(&(Code::S(2000), "1".into(), item.into(), String::new())),
                "가지호 시작 범위 중간 제{item}호 시행일이 전개되어야 함"
            );
        }
        assert!(
            !add.dates
                .contains_key(&(Code::S(2000), "1".into(), "1".into(), String::new())),
            "제1호의2 앞의 제1호는 범위에 없어야 함"
        );
        assert!(
            add.dates
                .contains_key(&(Code::S(3000), "1".into(), "1".into(), "나".into())),
            "목 범위 중간 나목 시행일이 전개되어야 함"
        );
        for art in [5000, 6000] {
            assert!(
                add.dates.contains_key(&(
                    Code::S(art),
                    String::new(),
                    String::new(),
                    String::new()
                )),
                "교차 조 항 범위 중간 조 {art} 시행일이 전개되어야 함"
            );
            assert!(
                add.refs.iter().any(|(c, _)| *c == Code::S(art)),
                "교차 조 항 범위 중간 조 {art}가 refs에 있어야 함"
            );
        }
        assert!(
            add.dates
                .contains_key(&(Code::S(7000), "1".into(), String::new(), String::new())),
            "교차 조 항 범위 끝 조 제1항 시행일이 전개되어야 함"
        );

        // #127 N1/N3: 역방향 범위와 끝점 포함 상한 초과는 명시 오류다.
        let err_of = |addendum: &str| -> bool {
            let law_in: LawIn = serde_json::from_value(serde_json::json!({
                "id": "ADDRANGE127C",
                "name": "범위시험법",
                "effective": "20260101",
                "addendum_date": "20260101",
                "addendum": addendum,
                "articles": [{ "code": 1000, "text": "제1조(목적) 목적." }],
            }))
            .unwrap();
            compact_law(law_in, "20260101", false).is_err()
        };
        for bad in [
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제100조부터 제2조까지의 개정규정은 2026년 7월 1일부터 시행한다.",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제5조의2부터 제2조까지의 개정규정은 2026년 7월 1일부터 시행한다.",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조제10항부터 제1항까지의 개정규정은 2026년 7월 1일부터 시행한다.",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조제1항제10호부터 제2호까지의 개정규정은 2026년 7월 1일부터 시행한다.",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조제1항제1호다목부터 가목까지의 개정규정은 2026년 7월 1일부터 시행한다.",
            // 끝점 포함 10001개·1001개는 상한 초과다.
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조부터 제10002조까지의 개정규정은 2026년 7월 1일부터 시행한다.",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조제1항부터 제1001항까지의 개정규정은 2026년 7월 1일부터 시행한다.",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조제1항제1호부터 제1001호까지의 개정규정은 2026년 7월 1일부터 시행한다.",
        ] {
            assert!(err_of(bad), "명시 오류여야 함: {bad}");
        }
        // 대조군: 끝점 포함 상한과 정확히 같으면 허용된다.
        for good in [
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조부터 제10001조까지의 개정규정은 2026년 7월 1일부터 시행한다.",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조제1항부터 제1000항까지의 개정규정은 2026년 7월 1일부터 시행한다.",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조제1항제1호부터 제1000호까지의 개정규정은 2026년 7월 1일부터 시행한다.",
        ] {
            assert!(!err_of(good), "상한 이내 범위는 허용되어야 함: {good}");
        }
    }

    #[test]
    fn addendum_cross_branch_endpoint_and_max_boundary_followup() {
        // #127 NB-1: 교차 본번호 끝점 가지조의 본호 쪽 중간 가지(의2..의(cs-1))도
        // 결함 대상이다.
        let keys = addendum_fault_keys(
            "범위시험법",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조부터 제5조의4까지의 개정규정은 2026년 7월 1일부터 시행한다.",
        );
        for art in ["2000", "3000", "4000", "5000", "5002", "5003", "5004"] {
            assert!(
                keys.iter().any(|k| k == &format!("addendumDangling:{art}")),
                "교차 본번호 가지조 끝점 범위 중간 {art} 결함이 있어야 함: {keys:?}"
            );
        }
        assert!(
            !keys.iter().any(|k| k == "addendumDangling:5001"),
            "관행상 없는 제5조의1을 합성하면 안 됨: {keys:?}"
        );
        let keys = addendum_fault_keys(
            "범위시험법",
            "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조의2부터 제5조의3까지의 개정규정은 2026년 7월 1일부터 시행한다.",
        );
        for art in ["2002", "3000", "4000", "5000", "5002", "5003"] {
            assert!(
                keys.iter().any(|k| k == &format!("addendumDangling:{art}")),
                "가지조 시작·교차 끝점 범위 중간 {art} 결함이 있어야 함: {keys:?}"
            );
        }
        // 대조군 (INV-10): 중간 가지까지 본문에 다 있으면 결함이 없다.
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "ADDRANGE127D",
            "name": "범위시험법",
            "effective": "20260101",
            "addendum_date": "20260101",
            "addendum": "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조부터 제5조의4까지의 개정규정은 2026년 7월 1일부터 시행한다.",
            "articles": [
                { "code": 2000, "text": "제2조(가) 가." },
                { "code": 3000, "text": "제3조(나) 나." },
                { "code": 4000, "text": "제4조(다) 다." },
                { "code": 5000, "text": "제5조(라) 라." },
                { "code": 5002, "text": "제5조의2(마) 마." },
                { "code": 5003, "text": "제5조의3(바) 바." },
                { "code": 5004, "text": "제5조의4(사) 사." }
            ],
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let ck = Checker::new(vec![law], "20260101".into());
        assert!(
            ck.addendum_faults()
                .iter()
                .all(|f| f.get("kind").and_then(|v| v.as_str()) != Some("addendumDangling")),
            "본문에 있는 중간 가지조까지 범위 조문은 결함이 아니어야 함"
        );
        // 음성 대조: 중간 가지 하나(제5조의3)만 빠지면 그 하나만 결함이다.
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "ADDRANGE127D2",
            "name": "범위시험법",
            "effective": "20260101",
            "addendum_date": "20260101",
            "addendum": "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제2조부터 제5조의4까지의 개정규정은 2026년 7월 1일부터 시행한다.",
            "articles": [
                { "code": 2000, "text": "제2조(가) 가." },
                { "code": 3000, "text": "제3조(나) 나." },
                { "code": 4000, "text": "제4조(다) 다." },
                { "code": 5000, "text": "제5조(라) 라." },
                { "code": 5002, "text": "제5조의2(마) 마." },
                { "code": 5004, "text": "제5조의4(사) 사." }
            ],
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let ck = Checker::new(vec![law], "20260101".into());
        let dangling: Vec<String> = ck
            .addendum_faults()
            .iter()
            .filter(|f| f.get("kind").and_then(|v| v.as_str()) == Some("addendumDangling"))
            .map(|f| {
                f.get("dst_art")
                    .or_else(|| f.get("art"))
                    .map(|v| v.to_string())
                    .unwrap_or_default()
            })
            .collect();
        assert_eq!(
            dangling,
            vec!["5003".to_string()],
            "빠진 중간 가지 제5조의3 하나만 결함이어야 함"
        );

        // #127 NB-3: 하위 범위 전개 중간 시행일·중간 가지호 보간을 시험으로 고정한다.
        // 호를 건너는 목, 같은 본조 가지호, 항을 건너는 호, 조→하위 단위 끝,
        // 항→가지호 끝(expand_item_prefix), 호→끝 가지호, 항→끝 가지호가 대상이다.
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "ADDRANGE127E",
            "name": "범위시험법",
            "effective": "20260101",
            "addendum_date": "20260101",
            "addendum": concat!(
                "제1조(시행일) 이 법은 공포한 날부터 시행한다. ",
                "다만, 제2조제1항제1호가목부터 제3호다목까지의 개정규정은 2026년 7월 1일부터 시행하고, ",
                "제3조제1항제1호의2부터 제5호의2까지의 개정규정은 2026년 8월 1일부터 시행하며, ",
                "제4조제1항제2호부터 제3항제4호까지의 개정규정은 2026년 9월 1일부터 시행하고, ",
                "제5조부터 제8조제2항제3호까지의 개정규정은 2026년 10월 1일부터 시행하며, ",
                "제9조제1항부터 제9조제1항제5호의3까지의 개정규정은 2026년 11월 1일부터 시행하고, ",
                "제10조제1항제1호부터 제10호의3까지의 개정규정은 2026년 12월 1일부터 시행하며, ",
                "제11조제1항제1호의2부터 제1호의4다목까지의 개정규정은 2027년 1월 1일부터 시행하고, ",
                "제12조제1항제1호가목부터 제3호의3다목까지의 개정규정은 2027년 2월 1일부터 시행하며, ",
                "제13조제1항제1호의2가목부터 제1호의5나목까지의 개정규정은 2027년 3월 1일부터 시행한다."
            ),
            "articles": [{ "code": 1000, "text": "제1조(목적) 목적." }],
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let add = law.add.expect("addendum parsed");
        let has = |art: i64, pn: &str, item: &str, mok: &str| -> bool {
            add.dates.contains_key(&(
                Code::S(art),
                pn.to_string(),
                item.to_string(),
                mok.to_string(),
            ))
        };
        // 호를 건너는 목: 제2호 전체와 끝 호 제3호의 가·나목.
        assert!(
            has(2000, "1", "2", ""),
            "호 건너는 목 중간 제2호 시행일 누락"
        );
        assert!(
            has(2000, "1", "3", "가"),
            "호 건너는 목 끝 호 가목 시행일 누락"
        );
        assert!(
            has(2000, "1", "3", "나"),
            "호 건너는 목 끝 호 나목 시행일 누락"
        );
        assert!(
            !has(2000, "1", "1", "나"),
            "잔여: 시작 호 시작 목 뒤는 전개하지 않음"
        );
        assert!(!has(2000, "1", "3", "라"), "끝 목 뒤 라목은 범위 밖");
        // 같은 본조 가지호: 중간 제2·3·4호, 끝 본호 제5호.
        for item in ["2", "3", "4", "5"] {
            assert!(
                has(3000, "1", item, ""),
                "같은 본조 가지호 범위 중간 제{item}호 시행일 누락"
            );
        }
        assert!(!has(3000, "1", "1", ""), "가지호 시작 앞 제1호는 범위 밖");
        assert!(
            !has(3000, "1", "5의1", ""),
            "관행상 없는 제5호의1은 합성 금지"
        );
        // 항을 건너는 호: 중간 제2항 전체와 끝 항 제1–3호.
        assert!(
            has(4000, "2", "", ""),
            "항 건너는 호 중간 제2항 시행일 누락"
        );
        assert!(
            has(4000, "3", "3", ""),
            "항 건너는 호 끝 항 제3호 시행일 누락"
        );
        assert!(
            !has(4000, "1", "1", ""),
            "잔여: 시작 항 시작 호 앞은 범위 밖"
        );
        // 조→하위 단위 끝: 중간 제6·7조, 끝 조 제1항과 제2항제1·2호.
        for art in [6000, 7000] {
            assert!(
                has(art, "", "", ""),
                "조→하위 범위 중간 조 {art} 시행일 누락"
            );
        }
        assert!(
            has(8000, "1", "", ""),
            "조→하위 범위 끝 조 제1항 시행일 누락"
        );
        assert!(
            has(8000, "2", "2", ""),
            "조→하위 범위 끝 조 제2항제2호 시행일 누락"
        );
        assert!(!has(8000, "2", "4", ""), "끝 호 뒤 제4호는 범위 밖");
        // 항→가지호 끝: 제1–4호, 제5호, 끝 가지 앞 제5호의2.
        for item in ["1", "2", "3", "4", "5", "5의2"] {
            assert!(
                has(9000, "1", item, ""),
                "항→가지호 범위 제{item}호 시행일 누락"
            );
        }
        assert!(
            !has(9000, "1", "5의1", ""),
            "관행상 없는 제5호의1은 합성 금지"
        );
        // 호→끝 가지호(교차 호): 중간 제2–9호, 끝 본호 제10호, 끝 가지 앞 제10호의2.
        for item in ["2", "9", "10", "10의2"] {
            assert!(
                has(10000, "1", item, ""),
                "호→가지호 범위 제{item}호 시행일 누락"
            );
        }
        assert!(
            !has(10000, "1", "10의1", ""),
            "관행상 없는 제10호의1은 합성 금지"
        );
        // 목 건너기 + 같은 본호 가지: 중간 제1호의3과 끝 가지호의 가·나목.
        assert!(
            has(11000, "1", "1의3", ""),
            "같은 본호 가지 끝점의 중간 가지 시행일 누락"
        );
        assert!(has(11000, "1", "1의4", "가"), "끝 가지호 가목 시행일 누락");
        assert!(has(11000, "1", "1의4", "나"), "끝 가지호 나목 시행일 누락");
        assert!(
            !has(11000, "1", "1의1", ""),
            "관행상 없는 제1호의1은 합성 금지"
        );
        // 항→끝 가지호(목 포함): 중간 제2호, 끝 본호 제3호, 끝 가지호 제3호의2.
        assert!(has(12000, "1", "2", ""), "목 건너기 중간 제2호 시행일 누락");
        assert!(
            has(12000, "1", "3", ""),
            "목 건너기 끝 본호 제3호 시행일 누락"
        );
        assert!(
            has(12000, "1", "3의2", ""),
            "목 건너기 끝 가지 제3호의2 시행일 누락"
        );
        assert!(has(12000, "1", "3의3", "가"), "끝 가지호 가목 시행일 누락");
        // 목 건너기 + 같은 본호 가지 끝점: 중간 제1호의3·의4와 끝 가지호의 가목.
        assert!(
            has(13000, "1", "1의3", ""),
            "같은 본호 가지 끝점의 제1호의3 시행일 누락"
        );
        assert!(
            has(13000, "1", "1의4", ""),
            "같은 본호 가지 끝점의 제1호의4 시행일 누락"
        );
        assert!(has(13000, "1", "1의5", "가"), "끝 가지호 가목 시행일 누락");
        assert!(
            !has(13000, "1", "1의1", ""),
            "관행상 없는 제1호의1은 합성 금지"
        );
        assert!(
            !has(13000, "1", "1의2", "나"),
            "잔여: 시작 호 시작 목 뒤는 전개하지 않음"
        );

        // #127 NB-2: 정확히 i64::MAX인 끝점에서도 넘침 패닉 없이 허용·명시 오류.
        let max = "9223372036854775807";
        let max_ok = |body: &str| -> bool {
            let a = format!(
                "제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, {body}의 개정규정은 2026년 7월 1일부터 시행한다."
            );
            let law_in: LawIn = serde_json::from_value(serde_json::json!({
                "id": "ADDRANGE127MAX",
                "name": "범위시험법",
                "effective": "20260101",
                "addendum_date": "20260101",
                "addendum": a,
                "articles": [{ "code": 1000, "text": "제1조(목적) 목적." }],
            }))
            .unwrap();
            compact_law(law_in, "20260101", false).is_ok()
        };
        for body in [
            format!("제2조의{max}부터 제2조의{max}까지"),
            format!("제2조제{max}항부터 제2조제{max}항까지"),
            format!("제2조제1항제1호의{max}부터 제2조제1항제1호의{max}까지"),
            format!("제2조제9223372036854775806항부터 제2조제{max}항까지"),
            format!("제2조의9223372036854775806부터 제2조의{max}까지"),
            format!("제2조제1항제1호의{max}부터 제2조제1항제1호의{max}다목까지"),
        ] {
            assert!(
                max_ok(&body),
                "i64::MAX 같은 끝점 범위는 패닉 없이 허용되어야 함: {body}"
            );
        }
        for body in [
            format!("제2조부터 제2조제{max}호의2까지"),
            format!("제2조부터 제5조제{max}호의2까지"),
            format!("제2조부터 제5조의{max}까지"),
            format!("제2조부터 제{max}조까지"),
        ] {
            assert!(
                !max_ok(&body),
                "i64::MAX 끝점 상한 초과는 패닉 없이 명시 오류여야 함: {body}"
            );
        }
        // 가지호 끝점 포함 상한 경계: 아래 호 끝 가지가 상한 계산에 포함된다.
        for (body, want_ok) in [
            ("제2조제1항제1호부터 제999호의2까지", true),
            ("제2조제1항제1호부터 제1000호의2까지", false),
            ("제2조제1항제1호부터 제998호의3까지", true),
            ("제2조제1항제1호부터 제999호의3까지", false),
            ("제2조제1항제1호부터 제1000호의3까지", false),
            ("제2조부터 제5조의9997까지", true),
            ("제2조부터 제5조의9998까지", false),
            ("제2조부터 제5조제1항제999호의2까지", true),
            ("제2조부터 제5조제1항제1000호의2까지", false),
            ("제2조부터 제5조제1항제998호의3까지", true),
            ("제2조부터 제5조제1항제999호의3까지", false),
            ("제2조부터 제5조제1항제1000호의3까지", false),
            ("제2조제1항제1호가목부터 제1000호다목까지", true),
            ("제2조제1항제1호가목부터 제1001호다목까지", false),
            ("제2조제1항제1호가목부터 제998호의3다목까지", true),
            ("제2조제1항제1호가목부터 제999호의3다목까지", false),
            ("제2조제1항제1호의2가목부터 제1호의1001나목까지", true),
            ("제2조제1항제1호의2가목부터 제1호의1002나목까지", false),
        ] {
            assert_eq!(max_ok(body), want_ok, "가지호 끝점 상한 경계: {body}");
        }
    }

    #[test]
    fn detc_nested_amend_history_paren_keeps_law_name() {
        // #600: 개정연혁 괄호 안에 다시 괄호가 있으면(`(2020. 1. 1. 법률 제17000호(특별개정법)로 개정된 것)`)
        // 안쪽만 가려져 바깥 `)` 가 남고, 법령명(`」`)을 못 찾아 대상이 0건이 된다.
        let dir = std::env::temp_dir().join(format!("klaw_detc_600_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let xml_path = dir.join("case1.xml");
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<DetcService>
  <사건번호>2023헌마9</사건번호>
  <종국일자>20240115</종국일자>
  <주문><p>「위헌시험법」(2020. 1. 1. 법률 제17000호(특별개정법)로 개정된 것) 제5조는 헌법에 위반된다.</p></주문>
</DetcService>"#;
        std::fs::write(&xml_path, xml).unwrap();
        let mut arts = IndexMap::new();
        arts.insert(
            Code::S(5000),
            vec![Art {
                deleted: false,
                aeff: "20200101".into(),
                paras: vec![],
                amend: String::new(),
                body: "제5조(시험) 시험은 다음과 같다.".into(),
                note_detc_cases: vec![],
            }],
        );
        let law = Law {
            id: "UNS1".into(),
            name: "위헌시험법".into(),
            context: false,
            leff: "20200101".into(),
            have: HashSet::new(),
            annex_unsure: false,
            annex_known: true,
            arts,
            add: None,
            signals: vec![],
            periods: vec![],
            expiries: vec![],
            base_date: String::new(),
            doc: None,
            doc_date: String::new(),
            reg_date: String::new(),
            old_version: false,
            eff_digits: "20200101".into(),
            kind: String::new(),
            mst: String::new(),
            effective_raw: String::new(),
            doc_date_raw: String::new(),
            prom_date: String::new(),
        };
        let ck = Checker::new(vec![law], "20260101".into());
        let fs = detc_file(&ck, xml_path.to_str().unwrap(), "20260101")
            .unwrap()
            .faults;
        let _ = std::fs::remove_dir_all(&dir);
        let msgs: Vec<&str> = fs
            .iter()
            .filter_map(|f| f.get("msg").and_then(|v| v.as_str()))
            .collect();
        assert_eq!(
            fs.len(),
            1,
            "겹친 괄호 개정연혁 뒤에서도 대상 조문을 찾아야 함: {msgs:?}"
        );
        assert!(msgs[0].contains("제5조"), "{msgs:?}");
    }

    #[test]
    fn detc_single_paragraph_item_target_detects_deleted_item() {
        // #600: 항 번호 없는 조문의 `제2조 제1호` 위헌 주문이 호 삭제를 보지 못하고 M 을 방출한다.
        let dir = std::env::temp_dir().join(format!("klaw_detc_600i_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let xml_path = dir.join("case1.xml");
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<DetcService>
  <사건번호>2023헌마9</사건번호>
  <종국일자>20240115</종국일자>
  <주문><p>「단일항시험법」 제2조 제1호는 헌법에 위반된다.</p></주문>
</DetcService>"#;
        std::fs::write(&xml_path, xml).unwrap();
        let mk_art = |items: Vec<Item>| Art {
            deleted: false,
            aeff: "20200101".into(),
            paras: vec![Para {
                no: Code::S(0),
                deleted: false,
                items,
            }],
            amend: String::new(),
            body: "제2조(기준) 1. 삭제 2. 미성년자".into(),
            note_detc_cases: vec![],
        };
        let mut arts = IndexMap::new();
        arts.insert(
            Code::S(2000),
            vec![mk_art(vec![
                Item {
                    no: Code::S(1000),
                    subs: vec![],
                    deleted: true,
                },
                Item {
                    no: Code::S(2000),
                    subs: vec![],
                    deleted: false,
                },
            ])],
        );
        let law = Law {
            id: "SP1".into(),
            name: "단일항시험법".into(),
            context: false,
            leff: "20200101".into(),
            have: HashSet::new(),
            annex_unsure: false,
            annex_known: true,
            arts,
            add: None,
            signals: vec![],
            periods: vec![],
            expiries: vec![],
            base_date: String::new(),
            doc: None,
            doc_date: String::new(),
            reg_date: String::new(),
            old_version: false,
            eff_digits: "20200101".into(),
            kind: String::new(),
            mst: String::new(),
            effective_raw: String::new(),
            doc_date_raw: String::new(),
            prom_date: String::new(),
        };
        let ck = Checker::new(vec![law], "20260101".into());
        let fs = detc_file(&ck, xml_path.to_str().unwrap(), "20260101")
            .unwrap()
            .faults;
        let msgs: Vec<&str> = fs
            .iter()
            .filter_map(|f| f.get("msg").and_then(|v| v.as_str()))
            .collect();
        assert!(
            fs.is_empty(),
            "이미 삭제된 제1호를 현행 원문에 있다고 하면 안 됨: {msgs:?}"
        );

        // 대조군: 남아 있는 제2호는 그대로 검출되어야 한다.
        let xml_keep = r#"<?xml version="1.0" encoding="UTF-8"?>
<DetcService>
  <사건번호>2023헌마9</사건번호>
  <종국일자>20240115</종국일자>
  <주문><p>「단일항시험법」 제2조 제2호는 헌법에 위반된다.</p></주문>
</DetcService>"#;
        std::fs::write(&xml_path, xml_keep).unwrap();
        let fs = detc_file(&ck, xml_path.to_str().unwrap(), "20260101")
            .unwrap()
            .faults;
        let _ = std::fs::remove_dir_all(&dir);
        let msgs: Vec<&str> = fs
            .iter()
            .filter_map(|f| f.get("msg").and_then(|v| v.as_str()))
            .collect();
        assert_eq!(fs.len(), 1, "남아 있는 제2호는 검출되어야 함: {msgs:?}");
        assert!(msgs[0].contains("제2조 제2호"), "{msgs:?}");
    }

    #[test]
    fn detc_mask_masks_nested_paren_spans_without_shifting_indexes() {
        // 겹친 개정연혁 괄호는 바깥 구간까지 한 번에 가린다 (#600).
        let s = "「시험법」(2020. 1. 1. 법률 제1호(별표)로 개정된 것) 제5조는 헌법에 위반된다.";
        let tb = char_bytes(s);
        let (ms, _mb) = detc_mask(s, &tb);
        assert_eq!(
            ms.chars().count(),
            s.chars().count(),
            "마스킹은 문자 수를 바꾸지 않는다"
        );
        assert!(
            !ms.contains("법률 제1호"),
            "겹친 괄호 안쪽까지 가려야 함: {ms}"
        );
        assert!(ms.contains("「시험법」"), "{ms}");
        assert!(ms.contains("제5조는"), "{ms}");

        // 바깥 괄호가 닫히지 않은 원문에서도 안쪽 짝은 가린다(예전 정규식 마스킹과 같은 자리).
        let s = "「시험법」 제5조 (미닫힘(안쪽) 끝";
        let tb = char_bytes(s);
        let (ms, _mb) = detc_mask(s, &tb);
        assert!(ms.contains("(미닫힘"), "짝이 없는 바깥 괄호는 남는다: {ms}");
        assert!(!ms.contains("(안쪽)"), "안쪽 짝은 가려야 함: {ms}");
    }

    #[test]
    fn addendum_parallel_applicability_and_detc_relative_mok_same_law_583() {
        // 1) 부칙 개정규정 병렬·범위·상대 하위 단위·적용일 (#583)
        let law_in: LawIn = serde_json::from_value(serde_json::json!({
            "id": "ADD583",
            "name": "부칙병렬시험법",
            "effective": "20260101",
            "addendum_date": "20260101",
            "addendum": concat!(
                "제1조(시행일) 제5조와 제6조의 개정규정은 2026년 5월 1일부터 시행한다.\n",
                "제2조(시행일 특례) 제7조 내지 제9조의 개정규정은 2026년 6월 1일부터 시행하고, 제10조 또는 제11조의 개정규정은 2026년 7월 1일부터 시행한다.\n",
                "제3조(하위 단위 시행일) 제2조제1항 및 제2항의 개정규정은 2026년 8월 1일부터 시행하고, 제3조제1항제1호 및 제2호의 개정규정은 2026년 9월 1일부터 시행한다.\n",
                "제4조(적용례) 제12조의 개정규정은 2027년 1월 1일부터 적용한다."
            ),
            "articles": [{"code": 2000, "text": "제2조"}, {"code": 3000, "text": "제3조"}]
        }))
        .unwrap();
        let law = compact_law(law_in, "20260101", false).unwrap();
        let add = law.add.as_ref().expect("addendum parsed");
        for (art, pn, itn, expected_date) in [
            (5000, "", "", "2026년 5월 1일"),
            (6000, "", "", "2026년 5월 1일"),
            (7000, "", "", "2026년 6월 1일"),
            (8000, "", "", "2026년 6월 1일"),
            (9000, "", "", "2026년 6월 1일"),
            (10000, "", "", "2026년 7월 1일"),
            (11000, "", "", "2026년 7월 1일"),
            (2000, "1", "", "2026년 8월 1일"),
            (2000, "2", "", "2026년 8월 1일"),
            (3000, "1", "1", "2026년 9월 1일"),
            (3000, "1", "2", "2026년 9월 1일"),
            (12000, "", "", "2027년 1월 1일"),
        ] {
            let key = (Code::S(art), pn.to_string(), itn.to_string(), String::new());
            assert!(
                add.dates
                    .get(&key)
                    .is_some_and(|ds| ds.contains(expected_date)),
                "부칙 표 누락 {key:?} -> {expected_date}: {:?}",
                add.dates
            );
        }
        let ref_codes: HashSet<Code> = add.refs.iter().map(|(c, _)| c.clone()).collect();
        for c in [
            2000, 3000, 5000, 6000, 7000, 8000, 9000, 10000, 11000, 12000,
        ] {
            assert!(
                ref_codes.contains(&Code::S(c)),
                "부칙 ref 누락 {c}: {ref_codes:?}"
            );
        }

        // 2) 헌재결정 상대 항·호 병렬/범위, 목 한정 partial=true, `같은 법률` 승계 (#583)
        let mk_art_full = || Art {
            deleted: false,
            aeff: "20200101".into(),
            paras: (1..=3)
                .map(|p| Para {
                    no: Code::S(p),
                    deleted: false,
                    items: (1..=3)
                        .map(|i| Item {
                            no: Code::S(i * 1000),
                            subs: vec![Sub {
                                no: Code::S(1),
                                deleted: false,
                            }],
                            deleted: false,
                        })
                        .collect(),
                })
                .collect(),
            amend: String::new(),
            body: "제2조 본문".into(),
            note_detc_cases: vec![],
        };
        let mut arts = IndexMap::new();
        for c in [2000, 3000, 4000, 5000, 6000] {
            arts.insert(Code::S(c), vec![mk_art_full()]);
        }
        let dlaw = Law {
            id: "DL583".into(),
            name: "시험법".into(),
            context: false,
            leff: "20200101".into(),
            have: HashSet::new(),
            annex_unsure: false,
            annex_known: true,
            arts,
            add: None,
            signals: vec![],
            periods: vec![],
            expiries: vec![],
            base_date: String::new(),
            doc: None,
            doc_date: String::new(),
            reg_date: String::new(),
            old_version: false,
            eff_digits: "20200101".into(),
            kind: String::new(),
            mst: String::new(),
            effective_raw: String::new(),
            doc_date_raw: String::new(),
            prom_date: String::new(),
        };
        let ck = Checker::new(vec![dlaw], "20260101".into());
        let jumun = concat!(
            "1. 시험법 제2조제1항 및 제2항은 헌법에 위반된다.\n",
            "2. 같은 법률 제3조는 헌법에 위반된다.\n",
            "3. 시험법 제4조제1항제1호 및 제2호는 헌법에 위반된다.\n",
            "4. 시험법 제5조제1항부터 제3항까지는 헌법에 위반된다.\n",
            "5. 시험법 제6조제1항제1호가목은 헌법에 위반된다.\n",
            "6. 시험법 제6조제1항제2호가목 및 나목은 헌법에 위반된다."
        );
        let parsed = detc_targets(jumun, &ck, None).unwrap();
        let flat: Vec<(Code, i64, Code, bool)> = parsed
            .into_iter()
            .flat_map(|(_, ts)| ts.into_iter().map(|t| (t.code, t.para, t.item, t.partial)))
            .collect();
        assert_eq!(
            flat,
            vec![
                (Code::S(2000), 1, Code::S(0), false),
                (Code::S(2000), 2, Code::S(0), false),
                (Code::S(3000), 0, Code::S(0), false),
                (Code::S(4000), 1, Code::S(1000), false),
                (Code::S(4000), 1, Code::S(2000), false),
                (Code::S(5000), 1, Code::S(0), false),
                (Code::S(5000), 2, Code::S(0), false),
                (Code::S(5000), 3, Code::S(0), false),
                (Code::S(6000), 1, Code::S(1000), true),
                (Code::S(6000), 1, Code::S(2000), true),
            ],
            "헌재결정 대상 집합 불일치 (#583): {flat:?}"
        );
    }

    // ------------------------------------------------------------ #766 경계 시험

    #[test]
    fn parse_date_arg_rejects_stray_separators() {
        assert_eq!(parse_date_arg("20260102", "--date").unwrap(), "20260102");
        assert_eq!(parse_date_arg("2026-01-02", "--date").unwrap(), "20260102");
        assert_eq!(
            parse_date_arg(" 2026-01-02 ", "--date").unwrap(),
            "20260102"
        );
        assert_eq!(parse_date_arg("", "--date").unwrap(), "");
        for bad in [
            "2 0 2 6 0 1 0 2",
            "2026--01--02",
            "2026.01.02",
            "2026/01/02",
            "2026-1-2",
            "20261301",
            "20260132",
        ] {
            assert!(
                parse_date_arg(bad, "--date").is_err(),
                "{bad} 를 받아들였다"
            );
        }
    }

    #[test]
    fn flag_accepts_only_booleans() {
        assert!(!flag(&Value::Null, "context").unwrap());
        assert!(flag(&Value::Bool(true), "context").unwrap());
        assert!(!flag(&Value::Bool(false), "context").unwrap());
        for bad in [
            Value::String("false".into()),
            Value::from(0),
            Value::from(1),
            serde_json::json!([]),
        ] {
            assert!(flag(&bad, "context").is_err(), "{bad} 를 참거짓으로 읽었다");
        }
    }

    #[test]
    fn dup_key_finds_repeats_at_any_level() {
        assert_eq!(dup_key(r#"{"a":1,"b":2}"#).unwrap(), None);
        assert_eq!(
            dup_key(r#"{"dst":"x","dst":"y"}"#).unwrap().as_deref(),
            Some("dst")
        );
        assert_eq!(
            dup_key(r#"{"a":{"k":1,"k":2}}"#).unwrap().as_deref(),
            Some("k")
        );
        assert_eq!(dup_key(r#"[{"a":1},{"b":2}]"#).unwrap(), None);
        assert_eq!(dup_key(r#"{"a":"\"q\"","b":"x"}"#).unwrap(), None);
        assert!(dup_key("{oops").is_err());
        // 서로게이트 쌍 이스케이프와 실제 문자는 같은 키다.
        assert_eq!(
            dup_key("{\"\\ud83d\\ude00\":1,\"😀\":2}")
                .unwrap()
                .as_deref(),
            Some("😀")
        );
        // 깊이 64를 넘어도 검사를 포기하지 않는다.
        let deep = format!(
            "{}{{\"k\":1,\"k\":2}}{}",
            "{\"a\":".repeat(100),
            "}".repeat(100)
        );
        assert_eq!(dup_key(&deep).unwrap().as_deref(), Some("k"));
        let deep_ok = format!("{}1{}", "{\"a\":".repeat(100), "}".repeat(100));
        assert_eq!(dup_key(&deep_ok).unwrap(), None);
    }

    #[test]
    fn code_rejects_bool_and_negative_numbers() {
        assert!(Code::from_value(&Value::Bool(true)).is_err());
        assert!(Code::from_value(&Value::from(-1)).is_err());
        assert!(Code::from_value(&serde_json::json!(-1000)).is_err());
        assert!(Code::from_value(&Value::from(1.5)).is_err());
        assert_eq!(Code::from_value(&Value::from(1000)).unwrap(), Code::S(1000));
        assert_eq!(Code::from_value(&Value::from(0)).unwrap(), Code::ZERO);
    }

    #[test]
    fn py_str_returns_error_instead_of_panicking() {
        assert_eq!(py_str(&Value::from("x")).unwrap(), "x");
        assert_eq!(py_str(&Value::Null).unwrap(), "None");
        assert_eq!(py_str(&Value::Bool(true)).unwrap(), "True");
        assert!(py_str(&serde_json::json!([2026, 1, 1])).is_err());
        assert!(py_str(&serde_json::json!({"a": 1})).is_err());
    }

    #[test]
    fn wrapped_err_message_ignores_falsy_nonstrings() {
        for falsy in [
            r#"{"err": false, "law": null}"#,
            r#"{"err": 0, "law": null}"#,
            r#"{"err": [], "law": null}"#,
            r#"{"err": "   ", "law": null}"#,
        ] {
            let w: Wrapped = serde_json::from_str(falsy).unwrap();
            assert!(w.err_message().is_none(), "{falsy}");
        }
        let w: Wrapped = serde_json::from_str(r#"{"err": {"a": 1}, "law": null}"#).unwrap();
        assert!(w.err_message().is_some());
        let w: Wrapped = serde_json::from_str(r#"{"err": "boom", "law": null}"#).unwrap();
        assert_eq!(w.err_message().as_deref(), Some("boom"));
    }

    #[test]
    fn glob_xml_reports_missing_directory_and_skipped_entries() {
        assert!(glob_xml("/nonexistent/detc-766").is_err());
        let base = std::env::temp_dir().join(format!("klaw-check-glob-766-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("sub")).unwrap();
        std::fs::write(base.join("a.xml"), "<r/>").unwrap();
        std::fs::write(base.join("sub/b.xml"), "<r/>").unwrap();
        std::fs::write(base.join("UP.XML"), "<r/>").unwrap();
        std::fs::write(base.join(".hidden.xml"), "<r/>").unwrap();
        std::fs::write(base.join("note.txt"), "x").unwrap();
        let g = glob_xml(base.to_str().unwrap()).unwrap();
        assert_eq!(g.files.len(), 2, "{:?}", g.files);
        // 대문자 확장자·숨김 파일에 더해 .txt 파일도 건너뜀으로 센다 (#24).
        assert_eq!(g.skipped.len(), 3, "{:?}", g.skipped);
        assert!(
            g.skipped.iter().any(|x| x.contains("note.txt")),
            "{:?}",
            g.skipped
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn period_helpers_and_faults_reject_year_zero_and_invalid_dates_771() {
        // 연도 0 및 달력 밖 날짜는 기준일과 기간 계산 모두에서 거부된다 (#771, Lean KLawC.Core.Period 정합)
        assert!(d8_tuple("00000229").is_none());
        assert!(d8_tuple("00000101").is_none());
        assert!(parse_basis_date("0000-02-29").is_err());
        assert!(parse_date_arg("00000101", "--date").is_err());

        assert_eq!(p_succ((2024, 13, 40)), (0, 0, 0));
        assert_eq!(p_succ((2023, 2, 30)), (0, 0, 0));
        assert_eq!(p_pred((0, 1, 1)), (0, 0, 0));
        assert_eq!(p_pred((1, 1, 1)), (0, 0, 0));
        assert_eq!(p_month_end((2024, 5, 10), 0), (0, 0, 0));
        assert_eq!(p_elapsed_day((2023, 2, 30), 1, "months"), (0, 0, 0));
        assert_eq!(p_elapsed_day((2024, 1, 1), 0, "days"), (0, 0, 0));
        assert_eq!(p_last_day((2024, 2, 31), 1, "months", false), (0, 0, 0));
        assert_eq!(p_last_day((2024, 2, 31), 1, "months", true), (0, 0, 0));
        assert!(!p_before((0, 0, 0), (2026, 12, 18)));
        assert!(!p_before((0, 2, 29), (2026, 12, 18)));

        // 무효한 공포일·시행일·만료일은 거짓 결함으로도, 침묵 통과로도 나가지 않고 명시 오류다
        let bad_eff = serde_json::json!({
            "prom": [0, 0, 0],
            "eff": [0, 0, 0],
            "form": "elapsed",
            "n": 6,
            "unit": "months",
            "text": "공포 후 6개월이 경과한 날부터 시행한다",
            "valid": {"from": "시행", "n": 2, "unit": "years", "text": "시행일부터 2년간 효력을 가진다"}
        });
        assert!(period_faults_for_law("000001", "시험법", &bad_eff, "20261218").is_err());

        let bad_prom = serde_json::json!({
            "prom": [2023, 2, 30],
            "eff": [2023, 3, 31],
            "form": "elapsed",
            "n": 1,
            "unit": "months",
            "text": "공포 후 1개월이 경과한 날부터 시행한다"
        });
        assert!(period_faults_for_law("000002", "시험법", &bad_prom, "20261218").is_err());

        let bad_exp = serde_json::json!({
            "targets": [{
                "art": 1000,
                "para": 0,
                "item": 0,
                "expires": [0, 2, 29],
                "prom": [2020, 1, 1],
                "mark": null,
                "quote": "0000년 2월 29일까지 효력을 가진다."
            }]
        });
        assert!(expiry_faults_for_law("000003", "시험법", &bad_exp, "20261218").is_err());
    }

    #[test]
    fn period_and_expiry_faults_reject_invalid_inputs_explicitly_862() {
        // 알 수 없는 단위는 연 단위로 접히지 않는다
        assert_eq!(p_expiry((2024, 1, 1), 1, "month"), (0, 0, 0));
        assert_eq!(p_elapsed_day((2024, 1, 1), 1, "month"), (0, 0, 0));
        assert_eq!(p_last_day((2024, 1, 1), 1, "year", false), (0, 0, 0));

        let base = serde_json::json!({
            "prom": [2024, 1, 1], "eff": [2024, 2, 1],
            "form": "elapsed", "n": 1, "unit": "months", "text": "공포 후 1개월이 경과한 날부터 시행한다"
        });
        // 정상 입력의 불일치는 그대로 결함 1건이다
        assert_eq!(
            period_faults_for_law("000001", "시험법", &base, "20261218")
                .unwrap()
                .len(),
            1
        );
        for (what, mut c) in [
            (
                "date 무효",
                serde_json::json!({"prom": [2024,1,1], "eff": [2024,2,1], "form": "date", "date": [0,2,29]}),
            ),
            (
                "eff 무효",
                serde_json::json!({"prom": [2024,1,1], "eff": [2024,2,30], "form": "date", "date": [2024,2,1]}),
            ),
            (
                "n 0",
                serde_json::json!({"prom": [2024,1,1], "eff": [2024,2,1], "form": "elapsed", "n": 0, "unit": "months"}),
            ),
            (
                "unit 오타",
                serde_json::json!({"prom": [2024,1,1], "eff": [2024,2,1], "form": "elapsed", "n": 1, "unit": "month"}),
            ),
            (
                "form 오타",
                serde_json::json!({"prom": [2024,1,1], "eff": [2024,2,1], "form": "elasped", "n": 1, "unit": "months"}),
            ),
            (
                "valid unit 오타",
                serde_json::json!({"prom": [2024,1,1], "eff": [2024,1,1], "form": "prom",
                "valid": {"from": "시행", "n": 1, "unit": "year", "text": "1년간 효력을 가진다"}}),
            ),
            (
                "valid n 0",
                serde_json::json!({"prom": [2024,1,1], "eff": [2024,1,1], "form": "prom",
                "valid": {"from": "시행", "n": 0, "unit": "years", "text": "0년간 효력을 가진다"}}),
            ),
            (
                "valid from 오타",
                serde_json::json!({"prom": [2024,1,1], "eff": [2024,1,1], "form": "prom",
                "valid": {"from": "시헹", "n": 1, "unit": "years", "text": "1년간 효력을 가진다"}}),
            ),
            (
                "valid 비객체",
                serde_json::json!({"prom": [2024,1,1], "eff": [2024,1,1], "form": "prom", "valid": "1년"}),
            ),
        ] {
            let _ = &mut c;
            assert!(
                period_faults_for_law("000001", "시험법", &c, "20261218").is_err(),
                "{what}"
            );
            // 기준일이 없어도 검증은 건너뛰지 않는다
            assert!(
                period_faults_for_law("000001", "시험법", &c, "").is_err(),
                "{what} (기준일 없음)"
            );
        }

        let target = |mark: Value| {
            serde_json::json!({"targets": [{
                "art": 1000, "para": 0, "item": 0,
                "expires": [2020, 12, 31], "prom": [2020, 1, 1], "mark": mark,
                "quote": "2020년 12월 31일까지 효력을 가진다."
            }]})
        };
        // mark 없음·공포일 이전 표시는 만료 결함, 공포일 뒤 표시는 개정으로 보고 억제한다
        assert_eq!(
            expiry_faults_for_law("000003", "시험법", &target(Value::Null), "20261218")
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            expiry_faults_for_law(
                "000003",
                "시험법",
                &target(serde_json::json!([2019, 1, 1])),
                "20261218"
            )
            .unwrap()
            .len(),
            1
        );
        assert!(expiry_faults_for_law(
            "000003",
            "시험법",
            &target(serde_json::json!([2021, 1, 1])),
            "20261218"
        )
        .unwrap()
        .is_empty());
        for (what, mark) in [
            ("mark 무효 날짜", serde_json::json!([0, 2, 29])),
            ("mark true", Value::Bool(true)),
            ("mark 문자열", Value::String("개정".into())),
        ] {
            assert!(
                expiry_faults_for_law("000003", "시험법", &target(mark.clone()), "20261218")
                    .is_err(),
                "{what}"
            );
            assert!(
                expiry_faults_for_law("000003", "시험법", &target(mark), "").is_err(),
                "{what} (기준일 없음)"
            );
        }
    }

    // ------------------------------------------------------------ #846 계약 시험

    fn issue846_law(v: serde_json::Value) -> Law {
        let li: LawIn = serde_json::from_value(v).unwrap();
        compact_law(li, "20260101", false).unwrap()
    }

    fn issue846_ref(dst: &str, dst_art: i64, extra: Vec<(&str, Value)>) -> Obj {
        let mut r = obj(vec![
            ("src", s("SELF")),
            ("src_name", s("시험법")),
            ("src_art", Value::from(1000)),
            ("src_para", Value::from(0)),
            ("src_item", Value::from(0)),
            ("dst", s(dst)),
            ("dst_name", s(dst)),
            ("dst_art", Value::from(dst_art)),
            ("dst_para", Value::from(0)),
            ("dst_item", Value::from(0)),
            ("dst_mok", Value::from(0)),
            ("quote", s("제9조")),
        ]);
        for (k, v) in extra {
            r.insert(k.into(), v);
        }
        r
    }

    #[test]
    fn issue846_amb_paren_list_marks_status_note_even_when_primary_resolves() {
        let laws = vec![
            issue846_law(
                serde_json::json!({"id":"G","name":"갑법","effective":"20260101",
                "articles":[{"code":2000,"text":"제2조(적용) 목적이다."}]}),
            ),
            issue846_law(
                serde_json::json!({"id":"SELF","name":"시험법","effective":"20260101",
                "articles":[{"code":1000,"text":"제1조(목적) 목적이다."}]}),
            ),
        ];
        let ck = Checker::new(laws, String::new());
        // 괄호 안 사슬 인용: 기본 대상(갑법 제2조)이 해소되고 alts=[자기 법령] 도 함께 남은 경우.
        let mut r = issue846_ref(
            "G",
            2000,
            vec![
                ("alts", serde_json::json!(["시험법"])),
                ("amb", Value::String("paren_list".into())),
            ],
        );
        let out = ck.check_ref(&mut r, false).unwrap();
        assert!(out.ok);
        assert_eq!(r.get("status").and_then(Value::as_str), Some("ok"));
        assert_eq!(
            r.get("status_note").and_then(Value::as_str),
            Some("ok_ambig"),
            "모호 표시가 있는 인용은 status_note 로 드러나야 한다: {r:?}"
        );

        // amb 가 문자열이 아니면 침묵 통과하지 않는다.
        let mut bad = issue846_ref("G", 2000, vec![("amb", Value::from(1))]);
        assert!(ck.check_ref(&mut bad, false).is_err());
    }

    #[test]
    fn issue846_alts_tries_past_fifth_candidate() {
        let mut laws = vec![issue846_law(
            serde_json::json!({"id":"SELF","name":"시험법","effective":"20260101",
            "articles":[{"code":1000,"text":"제1조(목적) 목적이다."}]}),
        )];
        let names = ["일법", "이법", "삼법", "사법", "오법"];
        for (i, nm) in names.iter().enumerate() {
            let arts = if i == 4 {
                serde_json::json!([{"code":9000,"text":"제9조(적용) 목적이다."}])
            } else {
                serde_json::json!([{"code":1000,"text":"제1조(목적) 목적이다."}])
            };
            laws.push(issue846_law(serde_json::json!({
                "id": format!("L{i}"), "name": nm, "effective": "20260101", "articles": arts
            })));
        }
        let ck = Checker::new(laws, String::new());
        // 다섯 후보를 모두 준다: 앞 넷은 대상 조가 없고 다섯째(오법)에만 제9조가 있다.
        let mut r = issue846_ref(
            "SELF",
            9000,
            vec![(
                "alts",
                serde_json::json!(["일법", "이법", "삼법", "사법", "오법"]),
            )],
        );
        let out = ck.check_ref(&mut r, false).unwrap();
        assert!(out.ok, "다섯 번째 후보가 시도되어야 한다: {r:?}");
        assert_eq!(r.get("dst").and_then(Value::as_str), Some("L4"));
        assert_eq!(r.get("dst_name").and_then(Value::as_str), Some("오법"));
        assert_eq!(
            r.get("status_note").and_then(Value::as_str),
            Some("ok_ambig")
        );
    }

    #[test]
    fn issue846_deleg_check_distinguishes_missing_child_and_received() {
        let laws = vec![
            issue846_law(
                serde_json::json!({"id":"A","name":"위임시험법","effective":"20260101",
                "articles":[{"code":2000,"text":"제2조(위임) 대통령령으로 정한다."}]}),
            ),
            issue846_law(
                serde_json::json!({"id":"D","name":"위임시험법 시행령","effective":"20260101",
                "articles":[{"code":1000,"text":"제1조(목적) 목적이다."}]}),
            ),
            issue846_law(
                serde_json::json!({"id":"A2","name":"문맥시험법","effective":"20260101",
                "articles":[{"code":2000,"text":"제2조(위임) 대통령령으로 정한다."}]}),
            ),
            issue846_law(
                serde_json::json!({"id":"D2","name":"문맥시험법 시행령","effective":"20260101",
                "context": true, "articles":[]}),
            ),
        ];
        let ck = Checker::new(laws, String::new());
        let row = |law_name: &str| {
            obj(vec![
                ("to", s("대통령령")),
                ("law", s("A")),
                ("law_name", s(law_name)),
                ("art", Value::from(2000)),
                ("para", Value::from(0)),
                ("quote", s("대통령령으로 정한다")),
            ])
        };
        let d = row("위임시험법");
        assert!(matches!(
            ck.deleg_check(&d, |_, _, _| true).unwrap(),
            DelegOutcome::Received
        ));
        match ck.deleg_check(&d, |_, _, _| false).unwrap() {
            DelegOutcome::Unreceived(f) => assert_eq!(
                f.get("kind").and_then(Value::as_str),
                Some("delegationUnreceived")
            ),
            _ => panic!("미수신이어야 함"),
        }
        assert!(matches!(
            ck.deleg_check(&row("없는법"), |_, _, _| false).unwrap(),
            DelegOutcome::NoChildLaw
        ));
        assert!(matches!(
            ck.deleg_check(&row("문맥시험법"), |_, _, _| false).unwrap(),
            DelegOutcome::ChildContext
        ));
        let other = obj(vec![("to", s("고시"))]);
        assert!(matches!(
            ck.deleg_check(&other, |_, _, _| false).unwrap(),
            DelegOutcome::NonDecree
        ));
        // deleg_fault 호환: 대통령령 아닌 행은 나머지 칸이 없어도 건너뛴다.
        assert!(ck.deleg_fault(&other, |_, _, _| false).unwrap().is_none());
    }

    #[test]
    fn issue846_junyong_cycle_uses_item_node_and_keeps_self_edge() {
        let laws = vec![
            issue846_law(
                serde_json::json!({"id":"A","name":"가법","effective":"20260101",
                "articles":[{"code":1000,"text":"제1조(적용) 목적이다.","paras":[
                    {"no":1,"text":"① 목적이다.","items":[
                        {"no":1000,"text":"1. 목적이다."},{"no":2000,"text":"2. 목적이다."}]}]}]}),
            ),
            issue846_law(
                serde_json::json!({"id":"B","name":"나법","effective":"20260101",
                "articles":[{"code":1000,"text":"제1조(목적) 목적이다."}]}),
            ),
        ];
        let ck = Checker::new(laws, String::new());
        let n = |l: &str, a: i64, p: i64, i: i64| {
            (Some(l.to_string()), Code::S(a), Code::S(p), Code::S(i))
        };
        // 호 단위로는 순환이 아닌 간선 쌍: A 제1조제1항제1호 -> B, B -> A 제1조제1항제2호
        let edges = vec![
            (n("A", 1000, 1, 1000), n("B", 1000, 0, 0)),
            (n("B", 1000, 0, 0), n("A", 1000, 1, 2000)),
        ];
        assert!(
            ck.junyong_faults(&edges).is_empty(),
            "호 단위로는 순환이 아니다"
        );

        // 같은 호로 돌아오는 자기 간선은 결함으로 남는다.
        let self_edge = vec![(n("A", 1000, 1, 1000), n("A", 1000, 1, 1000))];
        let fs = ck.junyong_faults(&self_edge);
        assert_eq!(fs.len(), 1, "{fs:?}");
        assert_eq!(
            fs[0].get("kind").and_then(Value::as_str),
            Some("junyongCycle")
        );
        assert_eq!(fs[0].get("item").and_then(Value::as_i64), Some(1000));
        let msg = fs[0].get("msg").and_then(Value::as_str).unwrap();
        assert!(
            msg.contains("제1항제1호"),
            "호 표시가 메시지에 있어야 함: {msg}"
        );

        // jun_nodes 가 src_item·dst_item 을 노드에 싣는다.
        let r = issue846_ref(
            "B",
            1000,
            vec![
                ("src_item", Value::from(1000)),
                ("dst_item", Value::from(2000)),
            ],
        );
        let (s_node, d_node) = jun_nodes(&r).unwrap();
        assert_eq!(s_node.3, Code::S(1000));
        assert_eq!(d_node.3, Code::S(2000));
    }

    #[test]
    fn valid_period_from_effective_day_uses_computed_effective_date_843() {
        // 부칙 시행일(공포 후 1개월이 경과한 날 = 2024-02-02)이 메타데이터 시행일자(2025-01-01)와
        // 다르다. "시행한 날부터 1년간 효력을 가진다"의 종료는 부칙 시행일에서 계산해야 한다.
        let c = serde_json::json!({
            "prom": [2024, 1, 1],
            "eff": [2025, 1, 1],
            "form": "elapsed",
            "n": 1,
            "unit": "months",
            "text": "공포 후 1개월이 경과한 날부터 시행한다",
            "valid": {"from": "시행", "n": 1, "unit": "years", "text": "시행한 날부터 1년간 효력을 가진다"}
        });
        let out = period_faults_for_law("000001", "시험법", &c, "20250601").unwrap();
        let kinds: Vec<&str> = out.iter().map(|f| f["kind"].as_str().unwrap()).collect();
        assert!(kinds.contains(&"effectiveDate"), "{out:?}");
        let v = out
            .iter()
            .find(|f| f["kind"] == "validityExpired")
            .expect("validityExpired");
        assert_eq!(v["start"], serde_json::json!([2024, 2, 2]), "{v:?}");
        // 두 읽기 모두 기준일 전에 끝나야 만료다
        assert_eq!(
            v["ends"],
            serde_json::json!([[2025, 2, 2], [2025, 2, 1]]),
            "{v:?}"
        );
    }

    #[test]
    fn expiry_shape_is_strict_in_check_843() {
        // targets 가 없거나 null 이거나 배열이 아니면 조용히 빈 결과가 아니라 명시 오류다.
        let d = "20261218";
        assert!(expiry_faults_for_law("1", "시험법", &serde_json::json!({}), d).is_err());
        assert!(
            expiry_faults_for_law("1", "시험법", &serde_json::json!({"targets": null}), d).is_err()
        );
        assert!(
            expiry_faults_for_law("1", "시험법", &serde_json::json!({"targets": {}}), d).is_err()
        );
        assert!(expiry_faults_for_law(
            "1",
            "시험법",
            &serde_json::json!({"targets": [{"art": 1}]}),
            d
        )
        .is_err());
        assert!(
            expiry_faults_for_law("1", "시험법", &serde_json::json!({"targets": [1]}), d).is_err()
        );
        assert_eq!(
            expiry_faults_for_law("1", "시험법", &serde_json::json!({"targets": []}), d)
                .unwrap()
                .len(),
            0
        );
    }

    #[test]
    fn issue_24_expiry_target_cannot_overwrite_fault_identity() {
        // 양성 대조: 정상 대상은 등급·종류·법령이 검사기가 정한 값 그대로이고
        // 대상 칸(art·expires·prom·mark·quote)은 결함에 실린다.
        let good = serde_json::json!({"targets": [{
            "art": 1000, "para": 0, "item": 0,
            "expires": [2020, 12, 31], "prom": [2020, 1, 1], "mark": null,
            "quote": "2020년 12월 31일까지 효력을 가진다."
        }]});
        let out = expiry_faults_for_law("000003", "시험법", &good, "20261218").unwrap();
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0]["grade"], serde_json::json!("M"));
        assert_eq!(out[0]["kind"], serde_json::json!("provisionExpired"));
        assert_eq!(out[0]["law"], serde_json::json!("000003"));
        assert_eq!(out[0]["law_name"], serde_json::json!("시험법"));
        assert_eq!(out[0]["art"], serde_json::json!(1000));
        assert_eq!(
            out[0]["quote"],
            serde_json::json!("2020년 12월 31일까지 효력을 가진다.")
        );

        // 음성 대조: 대상에 결함 정체성 칸이나 모르는 칸이 있으면 변조로 보지 않고
        // 명시 오류다. 만료 전 대상·기준일 없음에서도 검증을 건너뛰지 않는다.
        for key in [
            "grade",
            "kind",
            "law",
            "law_name",
            "basis",
            "msg",
            "unknown_field",
        ] {
            for (what, expires, date) in [
                ("만료", serde_json::json!([2020, 12, 31]), "20261218"),
                ("만료 전", serde_json::json!([2999, 12, 31]), "20261218"),
                ("기준일 없음", serde_json::json!([2020, 12, 31]), ""),
            ] {
                let mut target = serde_json::json!({
                    "art": 1000, "para": 0, "item": 0,
                    "expires": expires, "prom": [2020, 1, 1], "mark": null,
                    "quote": "효력을 가진다."
                });
                target[key] = serde_json::json!("A");
                let exp = serde_json::json!({"targets": [target]});
                assert!(
                    expiry_faults_for_law("000003", "시험법", &exp, date).is_err(),
                    "{key} ({what})"
                );
            }
        }
        // 인용 칸 타입과 좌표 칸은 만료 여부와 무관하게 검증한다.
        for (what, target) in [
            (
                "quote 숫자",
                serde_json::json!({"art": 1000, "para": 0, "item": 0,
                "expires": [2999, 12, 31], "prom": [2020, 1, 1], "mark": null, "quote": 123}),
            ),
            (
                "quote null",
                serde_json::json!({"art": 1000, "para": 0, "item": 0,
                "expires": [2020, 12, 31], "prom": [2020, 1, 1], "mark": null, "quote": null}),
            ),
            (
                "미래 대상 art 없음",
                serde_json::json!({"para": 0, "item": 0,
                "expires": [2999, 12, 31], "prom": [2020, 1, 1], "mark": null}),
            ),
            (
                "미래 대상 art 문자열",
                serde_json::json!({"art": "1000", "para": 0, "item": 0,
                "expires": [2999, 12, 31], "prom": [2020, 1, 1], "mark": null}),
            ),
        ] {
            let exp = serde_json::json!({"targets": [target]});
            assert!(
                expiry_faults_for_law("000003", "시험법", &exp, "20261218").is_err(),
                "{what}"
            );
            assert!(
                expiry_faults_for_law("000003", "시험법", &exp, "").is_err(),
                "{what} (기준일 없음)"
            );
        }
    }

    #[test]
    fn issue_16_alts_normalizes_law_name_and_rejects_non_string_elements() {
        let mk_law_art = |id: &str, name: &str, code: i64| {
            let mut arts = IndexMap::new();
            arts.insert(
                Code::S(code),
                vec![Art {
                    deleted: false,
                    aeff: String::new(),
                    paras: vec![],
                    amend: String::new(),
                    body: String::new(),
                    note_detc_cases: vec![],
                }],
            );
            Law {
                id: id.into(),
                name: name.into(),
                context: false,
                leff: "20250101".into(),
                have: HashSet::new(),
                annex_unsure: false,
                annex_known: true,
                arts,
                add: None,
                signals: vec![],
                periods: vec![],
                expiries: vec![],
                base_date: String::new(),
                doc: None,
                doc_date: String::new(),
                reg_date: String::new(),
                old_version: false,
                eff_digits: "20250101".into(),
                kind: String::new(),
                mst: String::new(),
                effective_raw: String::new(),
                doc_date_raw: String::new(),
                prom_date: String::new(),
            }
        };
        let checker = Checker::new(
            vec![
                mk_law_art("L1", "기본시험법", 1000),
                mk_law_art("L2", "대안시험법", 5000),
            ],
            "20260101".into(),
        );

        // 양성 대조: 공백(전각 공백 포함) 차이가 있는 대안 법령명("대안  시험\u{3000}법")도 norm 정규화 키로 byname 에서 해소된다.
        let mut r_ok = serde_json::json!({
            "src": "L1", "src_name": "기본시험법", "src_art": 1000, "src_para": 0, "src_item": 0,
            "dst": "L1", "dst_art": 5000, "dst_para": 0, "dst_item": 0,
            "quote": "제5조", "alts": ["대안  시험\u{3000}법"]
        });
        let res = checker
            .check_ref(r_ok.as_object_mut().unwrap(), false)
            .unwrap();
        assert!(res.ok && res.fault.is_none());
        assert_eq!(r_ok["dst"], "L2");
        assert_eq!(r_ok["dst_name"], "대안시험법");
        assert_eq!(r_ok["status_note"], "ok_ambig");

        // 음성 대조: 비문자열 원소(정수·객체)나 비배열 alts 는 해소 성공 경로에서도 침묵 무시되지 않고 명시 오류를 낸다.
        for bad_alts in [
            serde_json::json!([123]),
            serde_json::json!(["대안 시험법", 123]),
            serde_json::json!(false),
        ] {
            let mut r_bad = serde_json::json!({
                "src": "L1", "src_name": "기본시험법", "src_art": 1000, "src_para": 0, "src_item": 0,
                "dst": "L1", "dst_art": 1000, "dst_para": 0, "dst_item": 0,
                "quote": "제1조", "alts": bad_alts
            });
            assert!(checker
                .check_ref(r_bad.as_object_mut().unwrap(), false)
                .is_err());
        }
    }

    /// verify#24·#145: 입력의 낡은 `status_note`(문자열·비문자열 포함)가 모든 판정 경로에서
    /// 제거되거나 이번 실행의 새 표지로 덮어쓰인다 (INV-04·INV-10).
    #[test]
    fn issue_24_stale_status_note_is_stripped_on_every_path() {
        let mk_art = || Art {
            deleted: false,
            aeff: String::new(),
            paras: vec![],
            amend: String::new(),
            body: String::new(),
            note_detc_cases: vec![],
        };
        let mk_law = |id: &str, name: &str, art_code: i64, doc: Option<&str>, reg_date: &str| {
            let mut arts = IndexMap::new();
            arts.insert(Code::S(art_code), vec![mk_art()]);
            Law {
                id: id.into(),
                name: name.into(),
                context: false,
                leff: "20250101".into(),
                have: HashSet::new(),
                annex_unsure: false,
                annex_known: true,
                arts,
                add: None,
                signals: vec![],
                periods: vec![],
                expiries: vec![],
                base_date: String::new(),
                doc: doc.map(str::to_string),
                doc_date: String::new(),
                reg_date: reg_date.into(),
                old_version: false,
                eff_digits: if doc.is_none() {
                    "20250101".into()
                } else {
                    String::new()
                },
                kind: String::new(),
                mst: String::new(),
                effective_raw: String::new(),
                doc_date_raw: String::new(),
                prom_date: String::new(),
            }
        };
        let checker = Checker::new(
            vec![
                mk_law("L1", "시험법", 1000, None, ""),
                mk_law("L2", "대안법", 2000, None, ""),
                mk_law("CASE_REG", "회신례등록", 1000, Some("expc"), "20250601"),
                mk_law("CASE_UNV", "회신례미상", 1000, Some("expc"), "20240101"),
            ],
            "20260101".into(),
        );
        let mk_row = |src: &str,
                      src_name: &str,
                      dst: serde_json::Value,
                      dst_art: i64,
                      stale: &serde_json::Value| {
            serde_json::json!({
                "src": src, "src_name": src_name, "src_art": 1000, "src_para": 0, "src_item": 0,
                "dst": dst, "dst_art": dst_art, "dst_para": 0, "dst_item": 0,
                "quote": "제1조", "status_note": stale
            })
        };

        for stale in [
            serde_json::json!("ok_ambig"),
            serde_json::json!("regDate"),
            serde_json::json!("versionUnknown"),
            serde_json::json!(123),
            serde_json::json!(true),
            serde_json::json!(["stale"]),
        ] {
            // 음성 대조 1: 깨끗이 해소되는 인용(ok)에는 어떤 낡은 status_note 도 남지 않는다.
            let mut r_ok = mk_row("L1", "시험법", serde_json::json!("L1"), 1000, &stale);
            let res = checker
                .check_ref(r_ok.as_object_mut().unwrap(), false)
                .unwrap();
            assert!(res.ok && res.fault.is_none());
            assert_eq!(r_ok["status"], "ok");
            assert!(
                r_ok.get("status_note").is_none(),
                "stale={stale} survived ok path: {r_ok}"
            );

            // 음성 대조 2: 결함 인용(fault)에도 낡은 status_note 가 남지 않는다.
            let mut r_fault = mk_row("L1", "시험법", serde_json::json!("L1"), 9000, &stale);
            let res = checker
                .check_ref(r_fault.as_object_mut().unwrap(), false)
                .unwrap();
            assert!(!res.ok && res.fault.is_some());
            assert_eq!(r_fault["status"], "fault");
            assert!(
                r_fault.get("status_note").is_none(),
                "stale={stale} survived fault path: {r_fault}"
            );

            // 음성 대조 3: 외부 인용(dst: null)에도 낡은 status_note 가 남지 않는다.
            let mut r_ext = mk_row("L1", "시험법", serde_json::Value::Null, 1000, &stale);
            checker
                .check_ref(r_ext.as_object_mut().unwrap(), false)
                .unwrap();
            assert_eq!(r_ext["status"], "external");
            assert!(
                r_ext.get("status_note").is_none(),
                "stale={stale} survived external path: {r_ext}"
            );

            // 양성 대조 1(amb): 실제 모호 표시가 있으면 낡은 값(예: "regDate"·123)을 지우고 ok_ambig 를 새로 쓴다.
            let mut r_amb = mk_row("L1", "시험법", serde_json::json!("L1"), 1000, &stale);
            r_amb["amb"] = serde_json::json!("paren_list");
            let res = checker
                .check_ref(r_amb.as_object_mut().unwrap(), false)
                .unwrap();
            assert!(res.ok);
            assert_eq!(r_amb["status"], "ok");
            assert_eq!(r_amb["status_note"], "ok_ambig", "stale={stale}");

            // 양성 대조 2(alt-switch): 대안 법령으로 전환되면 낡은 값(예: "regDate"·123)을 지우고 ok_ambig 를 새로 쓴다.
            let mut r_alt = mk_row("L1", "시험법", serde_json::json!("L1"), 2000, &stale);
            r_alt["alts"] = serde_json::json!(["대안법"]);
            let res = checker
                .check_ref(r_alt.as_object_mut().unwrap(), false)
                .unwrap();
            assert!(res.ok);
            assert_eq!(r_alt["status"], "ok");
            assert_eq!(r_alt["dst"], "L2");
            assert_eq!(r_alt["status_note"], "ok_ambig", "stale={stale}");

            // 양성 대조 3(regDate): 회신일 미상·등록일시 신호 경로에서 낡은 값(예: "ok_ambig"·123)을 regDate 로 덮어쓴다.
            let mut r_reg = mk_row(
                "CASE_REG",
                "회신례등록",
                serde_json::json!("L1"),
                9000,
                &stale,
            );
            let res = checker
                .check_ref(r_reg.as_object_mut().unwrap(), false)
                .unwrap();
            assert!(!res.ok && res.fault.is_some());
            assert_eq!(r_reg["status"], "fault");
            assert_eq!(r_reg["status_note"], "regDate", "stale={stale}");

            // 양성 대조 4(unverifiable): 검증 불가 경로에서 낡은 값(예: "ok_ambig"·"regDate"·123)을 사유(versionUnknown)로 덮어쓴다.
            let mut r_unv = mk_row(
                "CASE_UNV",
                "회신례미상",
                serde_json::json!("L1"),
                9000,
                &stale,
            );
            let res = checker
                .check_ref(r_unv.as_object_mut().unwrap(), false)
                .unwrap();
            assert!(!res.ok && res.fault.is_none());
            assert_eq!(r_unv["status"], "unverifiable");
            assert_eq!(r_unv["status_note"], "versionUnknown", "stale={stale}");
        }
    }

    /// verify#24: 일반 법령(doc 없음) 인용의 `doubt` 도 결함 단정을 막는다 (INV-05·INV-10).
    /// 생산자가 현행 조로 단정할 수 없다고 표시한 인용이 출처 종류만으로 A등급이 되면 안 된다.
    #[test]
    fn issue_24_doubt_on_general_law_is_unverifiable_not_a_fault() {
        let mut arts = IndexMap::new();
        arts.insert(
            Code::S(1000),
            vec![Art {
                deleted: false,
                aeff: String::new(),
                paras: vec![],
                amend: String::new(),
                body: String::new(),
                note_detc_cases: vec![],
            }],
        );
        let checker = Checker::new(
            vec![Law {
                id: "L1".into(),
                name: "시험법".into(),
                context: false,
                leff: String::new(),
                have: HashSet::new(),
                annex_unsure: false,
                annex_known: true,
                arts,
                add: None,
                signals: vec![],
                periods: vec![],
                expiries: vec![],
                base_date: String::new(),
                doc: None,
                doc_date: String::new(),
                reg_date: String::new(),
                old_version: false,
                eff_digits: "20250101".into(),
                kind: String::new(),
                mst: String::new(),
                effective_raw: String::new(),
                doc_date_raw: String::new(),
                prom_date: String::new(),
            }],
            "20260101".into(),
        );
        let base = |dst_art: i64| {
            serde_json::json!({
                "src": "L1", "src_name": "시험법", "src_art": 1000, "src_para": 0, "src_item": 0,
                "dst": "L1", "dst_art": dst_art, "dst_para": 0, "dst_item": 0,
                "quote": "제9조"
            })
        };
        // 양성 대조: 없는 조 + doubt(oldVersion)면 A등급 결함이 아니라 검증 불가다.
        let mut r_doubt = base(9000);
        r_doubt["doubt"] = serde_json::json!("oldVersion");
        let res = checker
            .check_ref(r_doubt.as_object_mut().unwrap(), false)
            .unwrap();
        assert!(
            !res.ok && res.fault.is_none(),
            "doubt ref faulted: {r_doubt}"
        );
        assert_eq!(r_doubt["status"], "unverifiable");
        assert_eq!(r_doubt["status_note"], "oldVersion");
        // 음성 대조 1: doubt 없는 같은 인용은 그대로 A등급 danglingArticle 결함이다.
        let mut r_plain = base(9000);
        let res = checker
            .check_ref(r_plain.as_object_mut().unwrap(), false)
            .unwrap();
        let f = res.fault.expect("plain dangling ref must fault");
        assert_eq!(f["grade"], "A");
        assert_eq!(f["kind"], "danglingArticle");
        assert_eq!(r_plain["status"], "fault");
        // 음성 대조 2: 빈 doubt 는 표시가 아니므로 결함을 가리지 않는다.
        let mut r_empty = base(9000);
        r_empty["doubt"] = serde_json::json!("");
        let res = checker
            .check_ref(r_empty.as_object_mut().unwrap(), false)
            .unwrap();
        assert_eq!(res.fault.expect("empty doubt must fault")["grade"], "A");
        assert_eq!(r_empty["status"], "fault");
        // 양성 대조 2: 해소되는 인용은 doubt 가 있어도 ok 다 (doubt 는 단정만 막는다).
        let mut r_ok = base(1000);
        r_ok["doubt"] = serde_json::json!("oldVersion");
        let res = checker
            .check_ref(r_ok.as_object_mut().unwrap(), false)
            .unwrap();
        assert!(res.ok && res.fault.is_none());
        assert_eq!(r_ok["status"], "ok");
    }

    /// #839·#841: 문언 신호는 삭제된 호·목과 no_sem 조, 옛 판본·보조 문서를 세지 않는다.
    #[test]
    fn issue_839_841_signal_skips_deleted_nosem_old_aux() {
        let mk = |extra: &str, article_extra: &str, para_items: &str| {
            let j = format!(
                r#"{{"id":"L20","name":"시험법"{extra},"articles":[{{"code":1000{article_extra},"text":"제1조(목적) 이 법은 시험을 목적으로 한다.","paras":[{{"no":1,"text":"① 시험은 2023년 2월 29일 또는 또는 한다.","items":[{para_items}]}}]}}]}}"#,
            );
            serde_json::from_str::<LawIn>(&j).unwrap()
        };
        // 양성: 현행 법령의 살아 있는 문장은 날짜·반복어 신호를 낸다
        let base = compact_law(mk("", "", ""), "20260101", false).unwrap();
        let kinds = |l: &Law| -> Vec<String> {
            l.signals
                .iter()
                .filter_map(|s| s.get("kind").and_then(|v| v.as_str()).map(String::from))
                .collect()
        };
        let ks = kinds(&base);
        assert!(ks.iter().any(|k| k == "invalidDate"), "{ks:?}");
        assert!(ks.iter().any(|k| k == "repeatedWord"), "{ks:?}");

        // 음성: 옛 판본(old_version)·보조 문서(doc=oldAndNew)는 신호를 내지 않는다
        let old = compact_law(mk(r#","old_version":true"#, "", ""), "20260101", false).unwrap();
        assert!(old.signals.is_empty(), "{:?}", old.signals);
        let aux = compact_law(mk(r#","doc":"oldAndNew""#, "", ""), "20260101", false).unwrap();
        assert!(aux.signals.is_empty(), "{:?}", aux.signals);
        // 양성 대조: 현행 국가법령 doc 은 신호를 낸다
        let cur = compact_law(mk(r#","doc":"eflaw_current""#, "", ""), "20260101", false).unwrap();
        assert!(!cur.signals.is_empty());

        // 음성: no_sem 조(별표 제목 자리)는 신호를 내지 않는다
        let ns = compact_law(mk("", r#","no_sem":true"#, ""), "20260101", false).unwrap();
        assert!(ns.signals.is_empty(), "{:?}", ns.signals);
        // 양성 대조: no_sem 이 아니면 신호를 낸다
        let live = compact_law(mk("", r#","no_sem":false"#, ""), "20260101", false).unwrap();
        assert!(!live.signals.is_empty());

        // 음성: 삭제된 호·목의 잘못된 날짜·반복어는 신호에서 빠진다
        let del_para = r#"{"no":1,"text":"① 시험은 2024년 2월 29일 시행한다.","items":[{"no":1000,"text":"1. 2023년 2월 29일 또는 또는","deleted":true,"subs":[{"no":1,"text":"가. 2023년 2월 29일 및 및","deleted":true}]}]}"#;
        let j = format!(
            r#"{{"id":"L20","name":"시험법","articles":[{{"code":1000,"text":"제1조(목적) 이 법은 시험을 목적으로 한다.","paras":[{del_para}]}}]}}"#
        );
        let dl = compact_law(
            serde_json::from_str::<LawIn>(&j).unwrap(),
            "20260101",
            false,
        )
        .unwrap();
        assert!(
            dl.signals.is_empty(),
            "삭제된 호·목 본문의 신호가 남았다: {:?}",
            dl.signals
        );
        // 양성 대조: 같은 호·목이 살아 있으면 신호를 낸다
        let j2 = j.replace(r#""deleted":true"#, r#""deleted":false"#);
        let lv = compact_law(
            serde_json::from_str::<LawIn>(&j2).unwrap(),
            "20260101",
            false,
        )
        .unwrap();
        assert!(!lv.signals.is_empty());
    }

    /// #20: 삭제된 항·호 번호는 자리 표지라 번호 건너뜀(paraJump·itemJump) 판정에서
    /// 그 자리를 차지한다. 삭제 본문 자체는 문언 신호 대상이 아니지만(#839),
    /// 번호까지 빼면 삭제가 있는 모든 조·항이 건너뜀으로 오탐된다.
    /// 삭제된 항 안의 호 번호 빈자리는 세지 않는다.
    #[test]
    fn issue_20_deleted_numbers_occupy_jump_slots() {
        let mk_del = |deleted_item: i64, last_para: i64, last_item: i64| {
            let j = format!(
                r#"{{"id":"L20","name":"시험법","articles":[{{"code":1000,"text":"제1조(목적) 이 법은 시험을 목적으로 한다.","paras":[{{"no":1,"text":"① 다음 각 호와 같다.","items":[{{"no":1000,"text":"1. 첫째","subs":[]}},{{"no":{deleted_item},"text":"2. 삭제 <2024. 6. 1.> 2023년 2월 29일 또는 또는","deleted":true,"subs":[]}},{{"no":{last_item},"text":"셋째","subs":[]}}]}},{{"no":2,"text":"② 삭제 <2024. 6. 1.>","deleted":true,"items":[{{"no":1000,"text":"1. 첫째","subs":[]}},{{"no":3000,"text":"3. 셋째","subs":[]}}]}},{{"no":{last_para},"text":"마지막 항이다.","items":[]}}]}}]}}"#,
            );
            compact_law(
                serde_json::from_str::<LawIn>(&j).unwrap(),
                "20260101",
                false,
            )
            .unwrap()
        };
        let mk = |last_para: i64, last_item: i64| mk_del(2000, last_para, last_item);
        let kinds = |l: &Law| -> Vec<String> {
            l.signals
                .iter()
                .filter_map(|s| s.get("kind").and_then(|v| v.as_str()).map(String::from))
                .collect()
        };
        // 음성: ①·②삭제·③, 제1호·제2호삭제·제3호는 건너뜀이 아니고 삭제 본문 신호도 없다
        let ok = mk(3, 3000);
        assert!(
            ok.signals.is_empty(),
            "삭제 번호 자리에서 오탐: {:?}",
            ok.signals
        );
        // 양성 대조: 삭제 자리 뒤 번호가 실제로 비면(④·제4호) 건너뜀을 낸다
        let pos = mk(4, 4000);
        let ks = kinds(&pos);
        assert!(ks.iter().any(|k| k == "paraJump"), "{ks:?}");
        assert!(ks.iter().any(|k| k == "itemJump"), "{ks:?}");
        let jump: Vec<_> = pos
            .signals
            .iter()
            .filter(|s| s["kind"] == "itemJump")
            .collect();
        assert_eq!(jump.len(), 1, "{:?}", pos.signals);
        assert_eq!(jump[0]["numbers"], serde_json::json!([1, 2, 4]));
        // 삭제된 호 번호가 0이면 자리 표지가 아니다: 1·0삭제·2는 건너뜀이
        // 아니고, 1·0삭제·3은 numbers=[1,3]으로 센다 (deleted 전달 고정)
        assert!(mk_del(0, 3, 2000).signals.is_empty());
        let z = mk_del(0, 3, 3000);
        let jump: Vec<_> = z
            .signals
            .iter()
            .filter(|s| s["kind"] == "itemJump")
            .collect();
        assert_eq!(jump.len(), 1, "{:?}", z.signals);
        assert_eq!(jump[0]["numbers"], serde_json::json!([1, 3]));
        assert!(
            jump[0]["msg"]
                .as_str()
                .unwrap()
                .contains("제1호 다음 제3호"),
            "{:?}",
            z.signals
        );
    }

    /// #20 잔여: 호 삭제 표지가 호 항목으로 쪼개지지 않고 항 본문에만
    /// 있으면(items=[1,3]) itemJump 오탐이 나면 안 되고, 삭제 자리 뒤가
    /// 실제로 비면 삭제 번호를 numbers 에 넣어 그대로 낸다 (INV-10).
    #[test]
    fn issue_20_para_body_deleted_item_occupies_jump_slot() {
        let mk = |para_text: &str, last_item: i64| {
            let j = serde_json::json!({
                "id": "L20", "name": "시험법",
                "articles": [{
                    "code": 1000,
                    "text": "제1조(목적) 이 법은 시험을 목적으로 한다.",
                    "paras": [{
                        "no": 1, "text": para_text,
                        "items": [
                            {"no": 1000, "text": "1. 첫째", "subs": []},
                            {"no": last_item, "text": "마지막 호", "subs": []}
                        ]
                    }]
                }]
            });
            compact_law(
                serde_json::from_value::<LawIn>(j).unwrap(),
                "20260101",
                false,
            )
            .unwrap()
        };
        let jump_numbers = |l: &Law| {
            l.signals
                .iter()
                .filter(|s| s["kind"] == "itemJump")
                .map(|s| s["numbers"].clone())
                .collect::<Vec<_>>()
        };
        // 음성: 항 본문에만 있는 `2. 삭제` 가 빈자리를 차지한다
        let ok = mk(
            "① 다음 각 호와 같다. 1. 첫째 2. 삭제 <2024. 6. 1.> 3. 셋째",
            3000,
        );
        assert!(
            jump_numbers(&ok).is_empty(),
            "항 본문 삭제 표지 오탐: {:?}",
            ok.signals
        );
        // 양성 대조: 삭제 자리 뒤가 실제로 비면 [1,2,4] 로 낸다
        let pos = mk(
            "① 다음 각 호와 같다. 1. 첫째 2. 삭제 <2024. 6. 1.> 4. 넷째",
            4000,
        );
        assert_eq!(
            jump_numbers(&pos),
            vec![serde_json::json!([1, 2, 4])],
            "{:?}",
            pos.signals
        );
        // 양성 대조: 산문 속 삭제 언급은 자리 표지가 아니다
        let prose = mk("① 제2호를 삭제한다.", 3000);
        assert_eq!(
            jump_numbers(&prose),
            vec![serde_json::json!([1, 3])],
            "{:?}",
            prose.signals
        );
        // #217 검증 후속: 따옴표 안의 다른 열거 `2. 삭제` 는 자리 표지가 아니다
        let quoted = mk("① 1. 첫째 「별표 1. 가 2. 삭제 3. 나」 3. 셋째", 3000);
        assert_eq!(
            jump_numbers(&quoted),
            vec![serde_json::json!([1, 3])],
            "{:?}",
            quoted.signals
        );
        // 음성: 쉼표·본문 끝 종료는 자리 표지다
        assert!(jump_numbers(&mk("① 1. 첫째 2. 삭제, 3. 셋째", 3000)).is_empty());
        assert!(jump_numbers(&mk("① 다음 각 호와 같다. 1. 첫째 2. 삭제", 3000)).is_empty());
        // 양성 대조: 현행 번호열 범위 밖(최댓값 초과) 삭제 표지는 무시하고 실제 빈자리를 낸다
        let out_of_range = mk("① 다음 각 호와 같다. 1. 첫째 5. 삭제 3. 셋째", 3000);
        assert_eq!(
            jump_numbers(&out_of_range),
            vec![serde_json::json!([1, 3])],
            "{:?}",
            out_of_range.signals
        );
    }

    /// #839: last_amend_date·art_body_key 가 삭제된 항·호·목 본문을 합치지 않는다.
    #[test]
    fn issue_839_amend_date_and_body_key_skip_deleted() {
        let art: ArtIn = serde_json::from_value(serde_json::json!({
            "code": 1000,
            "text": "제1조 <개정 2020.1.1.>",
            "paras": [
                {"no": 1, "text": "현행 <개정 2021.1.1.>", "items": [
                    {"no": 1000, "text": "가 <개정 2025.5.5.>", "deleted": true, "subs": []},
                    {"no": 2000, "text": "나", "deleted": false, "subs": [
                        {"no": 1, "text": "세목 <개정 2026.6.6.>", "deleted": true}
                    ]}
                ]}
            ]
        }))
        .unwrap();
        assert_eq!(
            last_amend_date(&art).unwrap(),
            "20210101",
            "삭제된 호·목의 개정일이 섞이면 안 된다"
        );
        let key = art_body_key(&art).unwrap();
        assert!(!key.contains("가"), "{key}");
        assert!(!key.contains("세목"), "{key}");
        assert!(key.contains("현행"), "{key}");
        // 양성 대조: 삭제 표지를 끄면 개정일과 본문 키에 들어온다
        let art2: ArtIn = serde_json::from_value(serde_json::json!({
            "code": 1000,
            "text": "제1조 <개정 2020.1.1.>",
            "paras": [
                {"no": 1, "text": "현행 <개정 2021.1.1.>", "items": [
                    {"no": 1000, "text": "가 <개정 2025.5.5.>", "deleted": false, "subs": []}
                ]}
            ]
        }))
        .unwrap();
        assert_eq!(last_amend_date(&art2).unwrap(), "20250505");
        assert!(art_body_key(&art2).unwrap().contains("가"));
    }

    /// #2: record_id KAT(klaw-num #83과 동일 해시)와 INV-10 양성·음성 대조.
    #[test]
    fn record_id_matches_num_kat_and_edition_rules() {
        let mk = |v: serde_json::Value| {
            let l: LawIn = serde_json::from_value(v).expect("law in");
            compact_law(l, "20260101", false).expect("compact")
        };
        let base =
            serde_json::json!({"id": "L1", "name": "시험법", "kind": "법률", "articles": []});
        let a = mk(base.clone());
        assert_eq!(
            a.record_id().0,
            "68110ca5816417f6145313ddf80d18d1f4b4ad4636b9e5c4e3a710089bfbd68b",
            "klaw-num KAT와 같은 정체성 해시여야 한다"
        );
        for (key, val) in [
            ("effective", serde_json::json!("20260101")),
            ("doc_date", serde_json::json!("20251225")),
            ("mst", serde_json::json!("123456")),
            ("prom_date", serde_json::json!("20250101")),
            ("old_version", serde_json::json!(true)),
            ("context", serde_json::json!(true)),
            ("doc", serde_json::json!("thdCmp_cite")),
        ] {
            let mut v = base.clone();
            v[key] = val;
            assert_ne!(
                mk(v).record_id(),
                a.record_id(),
                "{key} 변경은 정체성을 가른다"
            );
        }
        for key in ["effective", "doc_date", "mst", "prom_date"] {
            for val in [serde_json::Value::Null, serde_json::json!("")] {
                let mut v = base.clone();
                v[key] = val;
                assert_eq!(
                    mk(v).record_id(),
                    a.record_id(),
                    "{key} null/빈값은 누락과 같다"
                );
            }
        }
        let mut eff_int = base.clone();
        eff_int["effective"] = serde_json::json!(20260101);
        let mut eff_str = base.clone();
        eff_str["effective"] = serde_json::json!("20260101");
        assert_eq!(
            mk(eff_int).record_id(),
            mk(eff_str).record_id(),
            "effective 정수=십진 문자열"
        );
        let mut nfd = base.clone();
        nfd["name"] =
            serde_json::json!("\u{1109}\u{1175}\u{1112}\u{1165}\u{11b7}\u{1107}\u{1165}\u{11b8}");
        nfd["kind"] = serde_json::json!("\u{1107}\u{1165}\u{11b8}\u{1105}\u{1172}\u{11af}");
        assert_eq!(
            mk(nfd).record_id(),
            a.record_id(),
            "NFD 이름·종류는 NFC 원본과 같다"
        );
        let round = Law::from_cached(a.to_cached());
        assert_eq!(
            round.record_id(),
            a.record_id(),
            "캐시 왕복은 정체성을 바꾸지 않는다"
        );
        // 판본 칸을 서로 다른 비어 있지 않은 값으로 모두 채운 KAT (#85 validNB2):
        // effective/doc_date 교환 뮤턴트는 빈 칸 기준 대조로는 잡히지 않으므로 정확한 해시를 고정한다.
        let mut full = base.clone();
        full["effective"] = serde_json::json!("20260101");
        full["doc_date"] = serde_json::json!("20251225");
        full["mst"] = serde_json::json!("123456");
        full["prom_date"] = serde_json::json!("20250101");
        let f = mk(full);
        assert_eq!(
            f.record_id().0,
            "9c9f241284168d2e345e83f71cc07c94b223b1a0fdd18fc4d41a2de5486e8f3c",
            "판본 만재 KAT는 타 크레이트와 같은 해시여야 한다"
        );
        // 비어 있지 않은 정체성 칸의 캐시 왕복 (#85 validNB2): to_cached가
        // mst/effective_raw/doc_date_raw/prom_date를 떨어뜨리면 해시가 갈린다.
        let cached = f.to_cached();
        assert_eq!(cached.kind, "법률");
        assert_eq!(cached.mst, "123456");
        assert_eq!(cached.effective_raw, "20260101");
        assert_eq!(cached.doc_date_raw, "20251225");
        assert_eq!(cached.prom_date, "20250101");
        let f_round = Law::from_cached(cached);
        assert_eq!(
            f_round.record_id(),
            f.record_id(),
            "판본 만재 캐시 왕복은 정체성을 바꾸지 않는다"
        );
        // 정체성 칸 null 접기 (#85 validNB1): kind/doc null = "", old_version/context null = false = 누락.
        let empty = serde_json::json!({"id": "L1", "name": "시험법", "kind": "", "doc": "",
            "old_version": false, "context": false, "articles": []});
        let missing = serde_json::json!({"id": "L1", "name": "시험법", "articles": []});
        assert_eq!(
            mk(empty.clone()).record_id(),
            mk(missing).record_id(),
            "빈값·거짓은 누락과 같다"
        );
        for key in ["kind", "doc", "old_version", "context"] {
            let mut v = empty.clone();
            v[key] = serde_json::Value::Null;
            assert_eq!(
                mk(v).record_id(),
                mk(empty.clone()).record_id(),
                "{key} null은 빈값·거짓과 같다"
            );
        }
        // 음성 대조: null 접기가 비문자열·비참거짓·실수 판본 형을 삼키면 안 된다 (#90 validNB-2).
        for (key, val) in [
            ("kind", serde_json::json!(3)),
            ("doc", serde_json::json!(3)),
            ("old_version", serde_json::json!("false")),
            ("context", serde_json::json!(0)),
            ("effective", serde_json::json!(1.5)),
            ("doc_date", serde_json::json!(true)),
            ("mst", serde_json::json!([1])),
            ("prom_date", serde_json::json!(1.5)),
        ] {
            let mut bad = empty.clone();
            bad[key] = val;
            let l: LawIn = serde_json::from_value(bad).expect("law in");
            assert!(
                compact_law(l, "20260101", false).is_err(),
                "{key} 손상 형은 compact_law가 오류로 거부해야 한다"
            );
        }
    }

    /// #2 BLK-1: `klaw-xml` 실제 출력 모양 그대로인 행정규칙 두 판본의 충돌 방지(INV-10 양성/음성 대조).
    /// 공포일자(`prom_date`)만 다른 두 판본이 다른 `record_id` 를 받고, 같은 판본은 파일 이름·
    /// 조문 본문에 흔들리지 않는다. 4크레이트 정렬을 위해 해시를 `klaw-num` 과 같이 고정한다.
    #[test]
    fn record_id_admrul_prom_date_separates_editions_from_xml_shape() {
        let xml = |prom: &str, body: &str| {
            format!(
                r#"<AdmRulService>
            <행정규칙기본정보>
                <행정규칙ID>2100000200001</행정규칙ID>
                <행정규칙명>시험 행정규칙</행정규칙명>
                <행정규칙종류>훈령</행정규칙종류>
                <공포일자>{prom}</공포일자>
            </행정규칙기본정보>
            <조문내용>{body}</조문내용>
        </AdmRulService>"#
            )
        };
        let out = |file: &str, prom: &str, body: &str| {
            let law =
                klaw_xml::parse_law_bytes(file, xml(prom, body).as_bytes(), false, None, false)
                    .expect("klaw-xml parse");
            serde_json::to_value(&law).expect("klaw-xml json")
        };
        let mk = |v: serde_json::Value| {
            let l: LawIn = serde_json::from_value(v).expect("law in");
            compact_law(l, "20260101", false).expect("compact")
        };
        let body = "제1조(목적) 이 훈령은 시험을 목적으로 한다.";
        let a = out("2100000276532.xml", "20260326", body);
        let b = out("2100000289876.xml", "20261217", body);
        for j in [&a, &b] {
            assert_eq!(
                j["effective"], "",
                "klaw-xml 행정규칙은 effective 가 빈다: {j}"
            );
            assert!(
                j.get("mst").is_none(),
                "klaw-xml 출력에는 mst 키가 없다: {j}"
            );
            assert!(
                j.get("doc_date").is_none(),
                "klaw-xml 출력에는 doc_date 키가 없다: {j}"
            );
        }
        assert_eq!(a["id"], b["id"], "두 입력은 같은 행정규칙ID 다");
        assert_ne!(a["prom_date"], b["prom_date"], "두 판본은 공포일만 다르다");
        let ra = mk(a.clone()).record_id();
        let rb = mk(b.clone()).record_id();
        assert_ne!(
            ra, rb,
            "공포일만 다른 두 행정규칙 판본이 같은 RecordId 를 받는다"
        );
        let a2 = out(
            "renamed.xml",
            "20260326",
            "제1조(목적) 이 훈령은 다른 조문이다.",
        );
        assert_eq!(
            mk(a2).record_id(),
            ra,
            "같은 판본은 파일 이름·본문에 결합하지 않는다"
        );
        assert_eq!(
            ra.0, "5b0705dadfa71aafb5b94248764d84a62a5b83ec3504fa17061e62e10a7ad2af",
            "klaw-xml 행정규칙 판본 KAT가 타 크레이트와 같아야 한다"
        );
    }

    #[test]
    fn m2s3_prec_ultra_vires_positive_negative_and_witness_inv10() {
        let mk_law = |v: serde_json::Value| -> Law {
            let lin: LawIn = serde_json::from_value(v).unwrap();
            compact_law(lin, "20261225", true).unwrap()
        };
        let parent_act = mk_law(serde_json::json!({
            "id": "001000",
            "name": "가시험법",
            "kind": "법률",
            "effective": "20240101",
            "base_date": "20240101",
            "articles": [
                {"code": 10000, "text": "제10조(위임) 세부 기준은 대통령령으로 정한다.", "paras": []}
            ]
        }));
        let decree = mk_law(serde_json::json!({
            "id": "002000",
            "name": "가시험법 시행령",
            "kind": "대통령령",
            "effective": "20240101",
            "base_date": "20240101",
            "articles": [
                {"code": 3000, "text": "제3조(상위기준) 기준을 정한다.", "paras": []},
                {"code": 5000, "text": "제5조(한도)", "paras": [
                    {"no": 1, "text": "① 신청 한도는 과세표준 외 가산금까지 포함한다.", "items": []},
                    {"no": 2, "text": "② 삭제 <2024. 6. 1.>", "deleted": true, "items": []}
                ]},
                {"code": 6000, "text": "제6조(절차) 추가 의무를 부과한다. <개정 2026. 1. 10.>", "paras": []}
            ]
        }));
        let rule = mk_law(serde_json::json!({
            "id": "003000",
            "name": "가시험법 시행규칙",
            "kind": "부령",
            "effective": "20240101",
            "base_date": "20240101",
            "articles": [
                {"code": 4000, "text": "제4조(세부제한) 추가 서류를 요구한다.", "paras": []}
            ]
        }));
        let ordin = mk_law(serde_json::json!({
            "id": "004000",
            "name": "서울특별시 시험조례",
            "kind": "조례",
            "doc": "ordin",
            "effective": "20240101",
            "base_date": "20240101",
            "articles": [
                {"code": 7000, "text": "제7조(제한)", "paras": [
                    {"no": 2, "text": "② 법령의 위임 없이 영업시간을 제한한다.", "items": []}
                ]}
            ]
        }));
        let ck = Checker::new(
            vec![parent_act, decree, rule, ordin],
            "20261225".to_string(),
        );

        // 양성 1: 판결요지 위임일탈 무효 + 같은 영 지시어 + 개정 전(InForce) / 개정 후(AmendedAfter) 분기 + 모법 제10조 배제
        let xml_pos1 = r#"<PrecService>
            <사건번호>2024두10001</사건번호>
            <선고일자>2025. 5. 20.</선고일자>
            <법원명>대법원</법원명>
            <판시사항><![CDATA[<br/>[1] 가시험법 시행령 제5조 제1항 및 같은 영 제6조가 모법인 가시험법 제10조의 위임범위를 벗어나 무효인지 여부(적극)<br/>[2] 가시험법 시행령 제3조가 위임범위를 벗어나 무효인지 여부(소극)]]></판시사항>
            <판결요지><![CDATA[가시험법 시행령 제5조 제1항 및 같은 영 제6조의 절차 규정은 모법인 가시험법 제10조의 위임범위를 일탈하여 무효이다. 반면 가시험법 시행령 제3조가 모법의 위임범위를 벗어나 무효라고 할 수 없다.]]></판결요지>
        </PrecService>"#;
        let (o1, w1) = prec_bytes_tracked(&ck, "pos1.xml", xml_pos1.as_bytes()).unwrap();
        assert!(o1.seen && o1.skip.is_none());
        assert_eq!(
            o1.faults.len(),
            2,
            "제5조 제1항·제6조만 검출되어야 함: {:?}",
            o1.faults
        );
        assert_eq!(o1.faults[0]["grade"], "M");
        assert_eq!(o1.faults[0]["law"], "002000");
        assert_eq!(o1.faults[0]["art"], 5000);
        assert_eq!(o1.faults[0]["para"], 1);
        assert_eq!(o1.faults[0]["kind"], "ultraViresInForce");
        assert_eq!(o1.faults[0]["ruling"], "위임일탈무효");
        assert_eq!(o1.faults[1]["grade"], "M");
        assert_eq!(o1.faults[1]["art"], 6000);
        assert_eq!(o1.faults[1]["kind"], "ultraViresAmendedAfter");
        assert!(w1.as_ref().unwrap().is_valid(&ck));

        // 양성 2: 하위법령(시행규칙) ↔ 상위 하위법령(시행령) 대조 시 접두('상위법령인') 없이도 후행 조사('제3조의 위임범위' / '제3조에 위반')만으로 상위 근거 시행령 제3조를 배제하고 시행규칙 제4조만 검출
        let xml_pos2 = r#"<PrecService>
            <사건번호>2025두20002</사건번호>
            <선고일자>20250601</선고일자>
            <판결요지>「가시험법 시행규칙」 제4조는 「가시험법 시행령」 제3조의 위임범위를 벗어나 무효라고 할 것이다.</판결요지>
        </PrecService>"#;
        let (o2, _) = prec_bytes_tracked(&ck, "pos2.xml", xml_pos2.as_bytes()).unwrap();
        assert_eq!(o2.faults.len(), 1, "{:?}", o2.faults);
        assert_eq!(o2.faults[0]["law"], "003000");
        assert_eq!(o2.faults[0]["art"], 4000);

        // 양성 2b: 후행 조사가 근거 표지('와 달리')가 아니더라도 접두('상위법령인')만으로 상위 근거 시행령 제3조 배제 (prec_basis_before_rx 단독 격리)
        let xml_pos2b = r#"<PrecService>
            <사건번호>2025두20003</사건번호>
            <선고일자>20250602</선고일자>
            <판결요지>상위법령인 「가시험법 시행령」 제3조와 달리 「가시험법 시행규칙」 제4조는 모법의 위임 없이 추가 서류를 요구하여 무효이다.</판결요지>
        </PrecService>"#;
        let (o2b, _) = prec_bytes_tracked(&ck, "pos2b.xml", xml_pos2b.as_bytes()).unwrap();
        assert_eq!(o2b.faults.len(), 1, "{:?}", o2b.faults);
        assert_eq!(o2b.faults[0]["law"], "003000");
        assert_eq!(o2b.faults[0]["art"], 4000);

        // 양성 2c (#98 validNB-2): 접두('상위법령인') 없이 주격 조사 변형('제3조가 위임한' / '제3조가 정한' / '제3조 제1항이 위임한')만으로도 상위 근거 시행령 제3조를 배제하고 시행규칙 제4조만 검출
        for (tag_2c, yoji_2c) in [
            (
                "pos2c_ga_wiimhan",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 위임한 범위를 벗어나 무효이다.",
            ),
            (
                "pos2c_ga_jeonghan",
                "가시험법 시행규칙 제4조는 모법의 위임범위 내에서 가시험법 시행령 제3조가 정한 한계를 일탈하여 무효이다.",
            ),
            (
                "pos2c_para_i_wiimhan",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조 제1항이 위임한 범위를 벗어나 무효이다.",
            ),
        ] {
            let xml_2c = format!(
                "<PrecService><사건번호>2025두20004</사건번호><선고일자>20250603</선고일자><판결요지>{yoji_2c}</판결요지></PrecService>"
            );
            let (o2c, _) = prec_bytes_tracked(&ck, tag_2c, xml_2c.as_bytes()).unwrap();
            assert_eq!(o2c.faults.len(), 1, "{tag_2c}: {:?}", o2c.faults);
            assert_eq!(o2c.faults[0]["law"], "003000", "{tag_2c}");
            assert_eq!(o2c.faults[0]["art"], 4000, "{tag_2c}");
        }

        // 양성 2d (과소검출 방지 대조): 대상 하위법령 주어 뒤에 '가/이 위임범위를'·'가 위임 없이'가 올 때는 근거 조문으로 오인해 누락하면 안 됨
        let xml_pos2d = r#"<PrecService>
            <사건번호>2025두20005</사건번호>
            <선고일자>20250604</선고일자>
            <판시사항>가시험법 시행령 제5조 제1항이 위임범위를 벗어나 무효인지 여부(적극)</판시사항>
            <판결요지>가시험법 시행령 제5조 제1항이 위임 없이 납세의무를 확장하여 무효이다(대법관 김모의 반대의견 있음).</판결요지>
        </PrecService>"#;
        let (o2d, _) = prec_bytes_tracked(&ck, "pos2d.xml", xml_pos2d.as_bytes()).unwrap();
        assert_eq!(o2d.faults.len(), 1, "{:?}", o2d.faults);
        assert_eq!(o2d.faults[0]["law"], "002000");
        assert_eq!(o2d.faults[0]["art"], 5000);
        assert_eq!(o2d.faults[0]["para"], 1);

        // 양성 2e (#98 validNB-1 다수·반대 혼재 대조): 다수의견(제5조 제1항 무효)만 검출하고 뒤따르는 반대의견 블록(제6조·같은 영 제3조 무효 주장)은 격리
        let xml_pos2e = r#"<PrecService>
            <사건번호>2025두20006</사건번호>
            <선고일자>20250605</선고일자>
            <판결요지><![CDATA[[1] [다수의견] 가시험법 시행령 제5조 제1항은 모법인 가시험법 제10조의 위임범위를 벗어나 무효이다.
[대법관 김모의 반대의견] 가시험법 시행령 제6조도 모법의 위임범위를 벗어나 무효이다. 나아가 같은 영 제3조도 위임이 없어 효력이 없다.]]></판결요지>
        </PrecService>"#;
        let (o2e, _) = prec_bytes_tracked(&ck, "pos2e.xml", xml_pos2e.as_bytes()).unwrap();
        assert_eq!(o2e.faults.len(), 1, "{:?}", o2e.faults);
        assert_eq!(o2e.faults[0]["law"], "002000");
        assert_eq!(o2e.faults[0]["art"], 5000);
        assert_eq!(o2e.faults[0]["para"], 1);

        // 양성 2f (#98 validNB-1): 소수의견 가드가 다수의견 판시를 가리면 안 됨 —
        // 대조('반대의견과 달리 다수의견은')·부기('반대의견이 있으나')·항목 머리표
        // 복귀('2.' / '[나]')·다수의견 명시 복귀('그러나 다수의견은') 4유형 모두
        // 다수의견 제5조 제1항 1건만 검출하고 소수의견 제6조는 격리 (INV-05/INV-10)
        for (tag_2f, yoji_2f) in [
            (
                "pos2f_contrast_majority",
                "반대의견과 달리 다수의견은 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "pos2f_dissent_but_majority",
                "대법관 김모의 반대의견이 있으나 가시험법 시행령 제5조 제1항은 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos2f_dissent_i_issingineun_hana_majority",
                "대법관 김모의 반대의견이 있기는 하나 다수의견은 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "pos2f_item_number_reset",
                "[대법관 김모의 반대의견] 가시험법 시행령 제6조는 모법의 위임범위를 벗어나 무효이다. 2. 가시험법 시행령 제5조 제1항은 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos2f_item_bracket_reset",
                "[대법관 김모의 반대의견] 가시험법 시행령 제6조는 모법의 위임범위를 벗어나 무효이다. [나] 가시험법 시행령 제5조 제1항은 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos2f_majority_return",
                "반대의견의 요지는 다음과 같다. 가시험법 시행령 제6조는 모법의 위임범위를 벗어나 무효이다. 그러나 다수의견은 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
        ] {
            let xml_2f = format!(
                "<PrecService><사건번호>2025두20007</사건번호><선고일자>20250606</선고일자><판결요지>{yoji_2f}</판결요지></PrecService>"
            );
            let (o2f, _) = prec_bytes_tracked(&ck, tag_2f, xml_2f.as_bytes()).unwrap();
            assert_eq!(o2f.faults.len(), 1, "{tag_2f}: {:?}", o2f.faults);
            assert_eq!(o2f.faults[0]["law"], "002000", "{tag_2f}");
            assert_eq!(o2f.faults[0]["art"], 5000, "{tag_2f}");
            assert_eq!(o2f.faults[0]["para"], 1, "{tag_2f}");
        }
        // 음성 2f 대조: 소수의견이 주어인 대조 문장은 여전히 격리 (다수의견 언급만으로 풀지 않음)
        for (tag_2fn, yoji_2fn) in [
            (
                "neg2f_majority_contrast_dissent_subject",
                "다수의견과 달리 반대의견은 가시험법 시행령 제5조가 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "neg2f_dissent_subject_majority_is_mention",
                "반대의견은 다수의견이 가시험법 시행령 제5조를 유효하다고 본 것과 달리 가시험법 시행령 제5조가 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "neg2f_dissent_subject_majority_mention",
                "반대의견은 다수의견과 달리 가시험법 시행령 제5조가 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
        ] {
            let xml_2fn = format!(
                "<PrecService><사건번호>2025두20008</사건번호><선고일자>20250606</선고일자><판결요지>{yoji_2fn}</판결요지></PrecService>"
            );
            let (o2fn, _) = prec_bytes_tracked(&ck, tag_2fn, xml_2fn.as_bytes()).unwrap();
            assert!(o2fn.faults.is_empty(), "{tag_2fn}: {:?}", o2fn.faults);
        }

        // 양성 2g (#98 validNB-2 과소): 대상 조문이 주어인 관계절
        // ('제5조가 정한 한도는' / '제5조 제1항이 정한 한도는' / '제5조가 위임한 사항은')은
        // 근거 조문으로 오인해 누락하면 안 됨 (INV-10)
        for (tag_2g, yoji_2g, para_2g) in [
            (
                "pos2g_target_ga_jeonghan",
                "가시험법 시행령 제5조가 정한 한도는 모법의 위임범위를 벗어나 무효이다.",
                0,
            ),
            (
                "pos2g_target_para_i_jeonghan",
                "가시험법 시행령 제5조 제1항이 정한 한도는 모법의 위임범위를 벗어나 무효이다.",
                1,
            ),
            (
                "pos2g_target_ga_wiimhan",
                "가시험법 시행령 제5조가 위임한 사항은 모법의 위임범위를 벗어나 무효이다.",
                0,
            ),
        ] {
            let xml_2g = format!(
                "<PrecService><사건번호>2025두20009</사건번호><선고일자>20250607</선고일자><판결요지>{yoji_2g}</판결요지></PrecService>"
            );
            let (o2g, _) = prec_bytes_tracked(&ck, tag_2g, xml_2g.as_bytes()).unwrap();
            assert_eq!(o2g.faults.len(), 1, "{tag_2g}: {:?}", o2g.faults);
            assert_eq!(o2g.faults[0]["law"], "002000", "{tag_2g}");
            assert_eq!(o2g.faults[0]["art"], 5000, "{tag_2g}");
            assert_eq!(o2g.faults[0]["para"], para_2g, "{tag_2g}");
        }

        // 양성 2h (#98 validNB-2 과잉): '에 의하여/의해 위임된' 근거 조문은
        // 오탐하지 않고 시행규칙 제4조 1건만 검출 (INV-10 음성 대조)
        for (tag_2h, yoji_2h) in [
            (
                "pos2h_basis_uihayeo",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 의하여 위임된 범위를 벗어나 무효이다.",
            ),
            (
                "pos2h_basis_uihae",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 의해 위임된 범위를 벗어나 무효이다.",
            ),
        ] {
            let xml_2h = format!(
                "<PrecService><사건번호>2025두20010</사건번호><선고일자>20250608</선고일자><판결요지>{yoji_2h}</판결요지></PrecService>"
            );
            let (o2h, _) = prec_bytes_tracked(&ck, tag_2h, xml_2h.as_bytes()).unwrap();
            assert_eq!(o2h.faults.len(), 1, "{tag_2h}: {:?}", o2h.faults);
            assert_eq!(o2h.faults[0]["law"], "003000", "{tag_2h}");
            assert_eq!(o2h.faults[0]["art"], 4000, "{tag_2h}");
        }

        // 양성 3: 조례안무효확인 주문 직접 무효 선언 + 구판 인용 문구 현행 존치 검출
        let xml_pos3 = r#"<PrecService>
            <사건번호>2025추5001</사건번호>
            <선고일자>20250701</선고일자>
            <주문>「서울특별시 시험조례」 제7조 제2항은 무효임을 확인한다.</주문>
            <판결요지>구 「가시험법 시행령」 제5조 제1항 중 ‘과세표준 외 가산금’ 부분은 법률의 위임 없이 납세의무를 확장한 것으로서 효력이 없다.</판결요지>
        </PrecService>"#;
        let (o3, _) = prec_bytes_tracked(&ck, "pos3.xml", xml_pos3.as_bytes()).unwrap();
        assert_eq!(o3.faults.len(), 2, "{:?}", o3.faults);
        assert_eq!(o3.faults[0]["law"], "004000");
        assert_eq!(o3.faults[0]["ruling"], "조례·규칙무효");
        assert_eq!(o3.faults[1]["law"], "002000");
        assert_eq!(o3.faults[1]["old_version"], true);

        // 양성 4: 실제 대법원 조세·행정 판결요지 어미('무효인 규정이므로 ... 이 사건 처분은 위법하다') 검출
        let xml_pos4 = r#"<PrecService>
            <사건번호>2025두30003</사건번호>
            <선고일자>20250715</선고일자>
            <판결요지>가시험법 시행령 제5조 제1항은 모법인 가시험법 제10조의 위임범위를 벗어나 조세법률주의에 위배되어 무효인 규정이므로, 위 규정에 따라 한 이 사건 처분은 위법하다.</판결요지>
        </PrecService>"#;
        let (o4, _) = prec_bytes_tracked(&ck, "pos4.xml", xml_pos4.as_bytes()).unwrap();
        assert_eq!(o4.faults.len(), 1, "{:?}", o4.faults);
        assert_eq!(o4.faults[0]["law"], "002000");
        assert_eq!(o4.faults[0]["art"], 5000);
        assert_eq!(o4.faults[0]["para"], 1);

        // 음성 대조 (INV-05 / INV-10):
        // (a) 소극·무효 부정('보기는 어렵다' / '효력이 없다 할 것은 아니다'), (b) 원심 파기, (c) 【이유】 내 당사자 주장,
        // (d) 법률(모법) 무효 주장 및 삭제된 항, (e) 구판 문구 현행 부재, (f) 하급심 법원명,
        // (g) 주문 내 무효확인 청구 기각 및 개별 행정처분 무효확인(조례·법규 자체 무효 아님)
        for (tag, xml_neg) in [
            (
                "neg_sogeuk_and_not_void",
                r#"<PrecService><사건번호>2024두9001</사건번호><선고일자>20250501</선고일자>
                <판시사항>[1] 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효인지 여부(소극)</판시사항>
                <판결요지>가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효라고 보기는 어렵다.</판결요지></PrecService>"#,
            ),
            (
                "neg_not_void_hal_geot_ani",
                r#"<PrecService><사건번호>2024두9011</사건번호><선고일자>20250501</선고일자>
                <판결요지>가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 효력이 없다 할 것은 아니다.</판결요지></PrecService>"#,
            ),
            (
                "neg_lower_court_reversed",
                r#"<PrecService><사건번호>2024두9002</사건번호><선고일자>20250501</선고일자>
                <판결요지>가시험법 시행령 제5조 제1항이 위임범위를 일탈하여 무효라고 본 원심판결에는 위임입법의 한계에 관한 법리를 오해한 위법이 있다.</판결요지></PrecService>"#,
            ),
            (
                "neg_reason_party_claim_inv05",
                r#"<PrecService><사건번호>2024두9003</사건번호><선고일자>20250501</선고일자>
                <판례내용>【주문】상고를 기각한다.【이유】원고는 가시험법 시행령 제5조 제1항이 모법의 위임 없이 규정되어 무효이다. 또한 같은 영 제3조도 위임범위를 벗어나 무효라고 주장한다.</판례내용></PrecService>"#,
            ),
            (
                "neg_primary_statute_and_deleted_sub",
                r#"<PrecService><사건번호>2024두9004</사건번호><선고일자>20250501</선고일자>
                <판결요지>가시험법 제10조는 위임입법 한계를 벗어나 무효이다. 가시험법 시행령 제5조 제2항은 모법의 위임이 없어 무효이다.</판결요지></PrecService>"#,
            ),
            (
                "neg_old_phrase_absent",
                r#"<PrecService><사건번호>2024두9005</사건번호><선고일자>20250501</선고일자>
                <판결요지>구 가시험법 시행령 제5조 제1항 중 ‘이미 삭제된 옛 문구’ 부분은 모법의 위임범위를 벗어나 무효이다.</판결요지></PrecService>"#,
            ),
            (
                "neg_old_unquoted_whole_provision",
                r#"<PrecService><사건번호>2024두9015</사건번호><선고일자>20250501</선고일자>
                <판결요지>구 가시험법 시행령 제5조 제1항은 모법의 위임범위를 벗어나 무효이다.</판결요지></PrecService>"#,
            ),
            (
                "neg_current_partial_phrase_absent",
                r#"<PrecService><사건번호>2024두9016</사건번호><선고일자>20250501</선고일자>
                <판결요지>가시험법 시행령 제5조 제1항 중 ‘현행 조문에 없는 문구’ 부분은 모법의 위임범위를 벗어나 무효이다.</판결요지></PrecService>"#,
            ),
            (
                "neg_dissent_inline_inv05",
                r#"<PrecService><사건번호>2024두9017</사건번호><선고일자>20250501</선고일자>
                <판결요지>대법관 김모의 반대의견은 가시험법 시행령 제5조가 모법의 위임범위를 벗어나 무효이다.</판결요지></PrecService>"#,
            ),
            (
                "neg_concurring_inline_inv05",
                r#"<PrecService><사건번호>2024두9018</사건번호><선고일자>20250501</선고일자>
                <판결요지>별개의견에 따르면 가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효이다.</판결요지></PrecService>"#,
            ),
            (
                "neg_dissent_multiline_block_inv05",
                r#"<PrecService><사건번호>2024두9019</사건번호><선고일자>20250501</선고일자>
                <판결요지>[대법관 김모, 이모의 반대의견] 이 사건에서 가시험법 시행령 제5조 제1항은 법률유보원칙에 위배되어 무효이다. 나아가 같은 영 제6조도 위임범위를 일탈하여 효력이 없다.</판결요지></PrecService>"#,
            ),
            (
                "neg_lower_court_name",
                r#"<PrecService><사건번호>2024누9006</사건번호><선고일자>20250501</선고일자><법원명>서울고등법원</법원명>
                <판결요지>가시험법 시행령 제5조 제1항은 모법의 위임범위를 벗어나 무효이다.</판결요지></PrecService>"#,
            ),
            (
                "neg_jumun_claim_dismissed",
                r#"<PrecService><사건번호>2025추9007</사건번호><선고일자>20250501</선고일자>
                <주문>원고의 서울특별시 시험조례 제7조 제2항이 무효임을 확인한다는 청구를 기각한다.</주문></PrecService>"#,
            ),
            (
                "neg_jumun_disposition_void",
                r#"<PrecService><사건번호>2025두9008</사건번호><선고일자>20250501</선고일자>
                <주문>피고가 가시험법 시행령 제5조 제1항에 기하여 원고에게 한 부과처분은 무효임을 확인한다.</주문></PrecService>"#,
            ),
        ] {
            let (oneg, _) = prec_bytes_tracked(&ck, tag, xml_neg.as_bytes()).unwrap();
            assert!(
                oneg.faults.is_empty(),
                "음성 대조 {tag} 에서 거짓 양성 발생: {:?}",
                oneg.faults
            );
        }

        // #98 validNB-4 (1): 이름 접미사가 '…시행령'/'…규칙'/'…고시'이더라도 kind 가 법률·헌법·조약이거나 doc 이 trty 이면 반드시 제외되어야 함 (이름 폴백 우회 방지)
        let primary_with_sub_suffix_ck = Checker::new(
            vec![
                mk_law(serde_json::json!({
                    "id": "005001",
                    "name": "특례가시험시행령",
                    "kind": "법률",
                    "effective": "20240101",
                    "base_date": "20240101",
                    "articles": [{"code": 2000, "text": "제2조(특례) 특례를 정한다.", "paras": []}]
                })),
                mk_law(serde_json::json!({
                    "id": "005002",
                    "name": "헌법가시험규정",
                    "kind": "헌법",
                    "effective": "20240101",
                    "base_date": "20240101",
                    "articles": [{"code": 2000, "text": "제2조(헌법규정) 규정을 정한다.", "paras": []}]
                })),
                mk_law(serde_json::json!({
                    "id": "005003",
                    "name": "통상가시험규칙",
                    "kind": "조약",
                    "effective": "20240101",
                    "base_date": "20240101",
                    "articles": [{"code": 2000, "text": "제2조(조약규칙) 규칙을 정한다.", "paras": []}]
                })),
                mk_law(serde_json::json!({
                    "id": "005004",
                    "name": "해운가시험고시",
                    "kind": "고시",
                    "doc": "trty",
                    "effective": "20240101",
                    "base_date": "20240101",
                    "articles": [{"code": 2000, "text": "제2조(조약고시) 고시를 정한다.", "paras": []}]
                })),
                mk_law(serde_json::json!({
                    "id": "005005",
                    "name": "부령가시험규칙",
                    "kind": "부령",
                    "effective": "20240101",
                    "base_date": "20240101",
                    "articles": [{"code": 2000, "text": "제2조(부령규칙) 규칙을 정한다.", "paras": []}]
                })),
            ],
            "20261225".to_string(),
        );
        let xml_kind_isolation = r#"<PrecService>
            <사건번호>2025두9500</사건번호>
            <선고일자>20250610</선고일자>
            <판결요지>특례가시험시행령 제2조, 헌법가시험규정 제2조, 통상가시험규칙 제2조, 해운가시험고시 제2조 및 부령가시험규칙 제2조는 모법의 위임범위를 벗어나 무효이다.</판결요지>
        </PrecService>"#;
        let (okind, _) = prec_bytes_tracked(
            &primary_with_sub_suffix_ck,
            "kind_iso.xml",
            xml_kind_isolation.as_bytes(),
        )
        .unwrap();
        assert_eq!(
            okind.faults.len(),
            1,
            "법률·헌법·조약·trty는 이름이 하위법령 접미사여도 제외되고 부령 1건만 남아야 함: {:?}",
            okind.faults
        );
        assert_eq!(okind.faults[0]["law"], "005005");

        // #98 validNB-4 (3) 증인 과소무효화 격리 대조: 동일한 4개 법령 집합을 유지한 채 대상 하위법령의 단일 축(kind / base_date / doc)만 바꿨을 때 각각 PrecWitness 가 즉시 무효화되어야 함
        let mk_full_set = |decree_kind: &str,
                           decree_base: &str,
                           decree_doc: Option<&str>|
         -> Checker {
            let mut dec_json = serde_json::json!({
                "id": "002000",
                "name": "가시험법 시행령",
                "kind": decree_kind,
                "effective": "20240101",
                "base_date": decree_base,
                "articles": [
                    {"code": 3000, "text": "제3조(상위기준) 기준을 정한다.", "paras": []},
                    {"code": 5000, "text": "제5조(한도)", "paras": [
                        {"no": 1, "text": "① 신청 한도는 과세표준 외 가산금까지 포함한다.", "items": []},
                        {"no": 2, "text": "② 삭제 <2024. 6. 1.>", "deleted": true, "items": []}
                    ]},
                    {"code": 6000, "text": "제6조(절차) 추가 의무를 부과한다. <개정 2026. 1. 10.>", "paras": []}
                ]
            });
            if let Some(d) = decree_doc {
                dec_json["doc"] = serde_json::json!(d);
            }
            Checker::new(
                vec![
                    mk_law(serde_json::json!({
                        "id": "001000",
                        "name": "가시험법",
                        "kind": "법률",
                        "effective": "20240101",
                        "base_date": "20240101",
                        "articles": [{"code": 10000, "text": "제10조(위임) 세부 기준은 대통령령으로 정한다.", "paras": []}]
                    })),
                    mk_law(dec_json),
                    mk_law(serde_json::json!({
                        "id": "003000",
                        "name": "가시험법 시행규칙",
                        "kind": "부령",
                        "effective": "20240101",
                        "base_date": "20240101",
                        "articles": [{"code": 4000, "text": "제4조(세부제한) 추가 서류를 요구한다.", "paras": []}]
                    })),
                    mk_law(serde_json::json!({
                        "id": "004000",
                        "name": "서울특별시 시험조례",
                        "kind": "조례",
                        "doc": "ordin",
                        "effective": "20240101",
                        "base_date": "20240101",
                        "articles": [{"code": 7000, "text": "제7조(제한)", "paras": [{"no": 2, "text": "② 법령의 위임 없이 영업시간을 제한한다.", "items": []}]}]
                    })),
                ],
                "20261225".to_string(),
            )
        };
        let w1 = w1.unwrap();
        assert!(
            w1.is_valid(&mk_full_set("대통령령", "20240101", None)),
            "동일 4개 법령 집합에서는 PrecWitness 가 유효해야 함"
        );
        assert!(
            !w1.is_valid(&mk_full_set("법률", "20240101", None)),
            "동일 법령 집합에서 kind 만 변경 시 PrecWitness 가 반드시 무효화되어야 함"
        );
        assert!(
            !w1.is_valid(&mk_full_set("대통령령", "20250901", None)),
            "동일 법령 집합에서 base_date 만 변경 시 PrecWitness 가 반드시 무효화되어야 함"
        );
        assert!(
            !w1.is_valid(&mk_full_set("대통령령", "20240101", Some("trty"))),
            "동일 법령 집합에서 doc 만 변경 시 PrecWitness 가 반드시 무효화되어야 함"
        );
    }

    #[test]
    fn m2s3_prec_ultra_vires_dissent_majority_and_basis_bounds_inv10() {
        let mk_law = |v: serde_json::Value| -> Law {
            let lin: LawIn = serde_json::from_value(v).unwrap();
            compact_law(lin, "20261225", true).unwrap()
        };
        let ck = Checker::new(
            vec![
                mk_law(serde_json::json!({
                    "id": "001000", "name": "가시험법", "kind": "법률",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [{"code": 10000, "text": "제10조(위임) 세부 기준은 대통령령으로 정한다.", "paras": []}]
                })),
                mk_law(serde_json::json!({
                    "id": "002000", "name": "가시험법 시행령", "kind": "대통령령",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [
                        {"code": 3000, "text": "제3조(상위기준) 기준을 정한다.", "paras": []},
                        {"code": 5000, "text": "제5조(한도)", "paras": [
                            {"no": 1, "text": "① 신청 한도는 과세표준 외 가산금까지 포함한다.", "items": []},
                            {"no": 2, "text": "② 삭제 <2024. 6. 1.>", "deleted": true, "items": []}
                        ]},
                        {"code": 6000, "text": "제6조(절차) 추가 의무를 부과한다. <개정 2024. 1. 10.>", "paras": []}
                    ]
                })),
                mk_law(serde_json::json!({
                    "id": "003000", "name": "가시험법 시행규칙", "kind": "부령",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [{"code": 4000, "text": "제4조(세부제한) 추가 서류를 요구한다.", "paras": []}]
                })),
                mk_law(serde_json::json!({
                    "id": "004000", "name": "서울특별시 시험조례", "kind": "조례", "doc": "ordin",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [{"code": 7000, "text": "제7조(제한)", "paras": [
                        {"no": 2, "text": "② 법령의 위임 없이 영업시간을 제한한다.", "items": []}
                    ]}]
                })),
            ],
            "20261225".to_string(),
        );
        let prec = |tag: &str, yoji: &str| -> Vec<Obj> {
            let xml = format!(
                "<PrecService><사건번호>2025두20020</사건번호><선고일자>20250620</선고일자><판결요지>{yoji}</판결요지></PrecService>"
            );
            prec_bytes_tracked(&ck, tag, xml.as_bytes())
                .unwrap()
                .0
                .faults
        };

        // 양성 (#98 validNB-1): 소수의견이 주어여도 다수의견 주어가 앞선 절이나 별도 절에
        // 있으면 다수의견 판시로 검출 (INV-05/INV-10)
        for (tag, yoji) in [
            (
                "pos_dissent_eun_but_majority",
                "대법관 김모의 반대의견은 있지만 다수의견은 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "pos_dissent_eun_unna_majority",
                "대법관 김모의 반대의견은 있으나 다수의견은 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "pos_birok_dissent_eun_but_majority",
                "비록 반대의견은 있지만 다수의견은 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "pos_majority_before_dissent",
                "다수의견은 반대의견의 주장과 달리 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "pos_dissent_banmyeon_majority",
                "반대의견은 이 사건 조항이 무효라고 보는 반면, 다수의견은 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "pos_dissent_eun_but_no_majority_word",
                "대법관 김모의 반대의견은 있지만 가시험법 시행령 제5조 제1항은 모법의 위임범위를 벗어나 무효이다.",
            ),
            // 양성 (#98 validNB-3): 목적격+관형절 뒤 주제 명사도 대상 주어로 인식 (INV-10)
            (
                "pos_target_obj_chogwa_part",
                "가시험법 시행령 제5조가 정한 한도를 초과한 부분은 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_target_obj_neomeoseon_part",
                "가시험법 시행령 제5조 제1항이 정한 기준을 넘어선 부분은 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_target_jung_je2ho",
                "가시험법 시행령 제5조가 정한 사항 중 제2호는 모법의 위임범위를 벗어나 무효이다.",
            ),
        ] {
            let faults = prec(tag, yoji);
            assert_eq!(faults.len(), 1, "{tag}: {faults:?}");
            assert_eq!(faults[0]["law"], "002000", "{tag}");
            assert_eq!(faults[0]["art"], 5000, "{tag}");
        }

        // 음성 대조 (#98 validNB-1): 소수의견이 주어인 문장과 소수의견절 안의 다수의견 언급은
        // 계속 격리 (INV-05/INV-10)
        for (tag, yoji) in [
            (
                "neg_dissent_subject_alone",
                "대법관 김모의 반대의견은 가시험법 시행령 제5조가 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "neg_concurring",
                "별개의견에 따르면 가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "neg_majority_contrast_dissent_subj",
                "다수의견과 달리 반대의견은 가시험법 시행령 제5조가 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "neg_dissent_subj_majority_is_mention",
                "반대의견은 다수의견이 가시험법 시행령 제5조를 유효하다고 본 것과 달리 가시험법 시행령 제5조가 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "neg_dissent_subj_majority_mention",
                "반대의견은 다수의견과 달리 가시험법 시행령 제5조가 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "neg_dissent_subj_majority_mention_short",
                "반대의견은 다수의견이 유효하다고 본 것과 달리 가시험법 시행령 제5조가 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "neg_yoji_block",
                "반대의견의 요지는 다음과 같다. 가시험법 시행령 제6조는 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "neg_dissent_block",
                "[대법관 김모의 반대의견] 가시험법 시행령 제6조는 모법의 위임범위를 벗어나 무효이다.",
            ),
        ] {
            let faults = prec(tag, yoji);
            assert!(faults.is_empty(), "{tag}: {faults:?}");
        }

        // 양성 · 음성 대조 (#98 validNB-3·4): 목적격+관형절 확장과 '에서 위임된'·'에 의한 위임'·
        // '에 의해서 위임된' 변형 배제 후에도 근거 조문(시행령 제3조)은 계속 배제되고
        // 시행규칙 제4조 1건만 검출 (INV-10)
        for (tag, yoji) in [
            (
                "pos_basis_ga_wiimhan_chogwa",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 위임한 범위를 초과하여 무효이다.",
            ),
            (
                "pos_basis_ga_jeonghan_beomwi",
                "가시험법 시행규칙 제4조는 모법의 위임범위 내에서 가시험법 시행령 제3조가 정한 한계를 일탈하여 무효이다.",
            ),
            (
                "pos_basis_eseo_wiimdoen_sahang",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에서 위임된 사항을 정하면서 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_basis_eseo_wiimdoen_beomwi",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에서 위임된 범위를 벗어나 무효이다.",
            ),
            (
                "pos_basis_e_uihan_wiimbeomwi",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 의한 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_basis_e_uihaeseo_wiimdoen",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 의해서 위임된 범위를 벗어나 무효이다.",
            ),
            (
                "pos_basis_e_ttara_wiimdoen",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 따라 위임된 범위를 벗어나 무효이다.",
            ),
        ] {
            let faults = prec(tag, yoji);
            assert_eq!(faults.len(), 1, "{tag}: {faults:?}");
            assert_eq!(faults[0]["law"], "003000", "{tag}");
            assert_eq!(faults[0]["art"], 4000, "{tag}");
        }
    }

    #[test]
    fn m2s3_prec_ultra_vires_clause_attribution_relative_basis_inv10() {
        let mk_law = |v: serde_json::Value| -> Law {
            let lin: LawIn = serde_json::from_value(v).unwrap();
            compact_law(lin, "20261225", true).unwrap()
        };
        let ck = Checker::new(
            vec![
                mk_law(serde_json::json!({
                    "id": "001000", "name": "가시험법", "kind": "법률",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [{"code": 10000, "text": "제10조(위임) 세부 기준은 대통령령으로 정한다.", "paras": []}]
                })),
                mk_law(serde_json::json!({
                    "id": "002000", "name": "가시험법 시행령", "kind": "대통령령",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [
                        {"code": 3000, "text": "제3조(상위기준) 기준을 정한다.", "paras": []},
                        {"code": 5000, "text": "제5조(한도)", "paras": [
                            {"no": 1, "text": "① 신청 한도는 과세표준 외 가산금까지 포함한다.", "items": []},
                            {"no": 2, "text": "② 삭제 <2024. 6. 1.>", "deleted": true, "items": []}
                        ]},
                        {"code": 6000, "text": "제6조(절차) 추가 의무를 부과한다. <개정 2024. 1. 10.>", "paras": []}
                    ]
                })),
                mk_law(serde_json::json!({
                    "id": "003000", "name": "가시험법 시행규칙", "kind": "부령",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [{"code": 4000, "text": "제4조(세부제한) 추가 서류를 요구한다.", "paras": []}]
                })),
                mk_law(serde_json::json!({
                    "id": "004000", "name": "서울특별시 시험조례", "kind": "조례", "doc": "ordin",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [{"code": 7000, "text": "제7조(제한)", "paras": [
                        {"no": 2, "text": "② 법령의 위임 없이 영업시간을 제한한다.", "items": []}
                    ]}]
                })),
            ],
            "20261225".to_string(),
        );
        let prec = |tag: &str, yoji: &str| -> Vec<Obj> {
            let xml = format!(
                "<PrecService><사건번호>2025두20020</사건번호><선고일자>20250620</선고일자><판결요지>{yoji}</판결요지></PrecService>"
            );
            prec_bytes_tracked(&ck, tag, xml.as_bytes())
                .unwrap()
                .0
                .faults
        };

        // (1-a) 1문장 단위 소수/다수 귀속 (#98 validNB-1): 반대절 무효 + 다수절 무효가 한 문장에
        // 함께 있어도 반대절 대상은 누수하지 않고 다수절 대상 1건만 검출한다 (INV-05/INV-10)
        for (tag, yoji) in [
            (
                "pos_mixed_dissent_but_majority",
                "대법관 김모의 반대의견은 가시험법 시행령 제6조가 모법의 위임범위를 벗어나 무효라고 보나, 다수의견은 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "pos_mixed_dissent_banmyeon_majority",
                "반대의견은 가시험법 시행령 제6조가 모법의 위임범위를 벗어나 무효라고 보는 반면, 다수의견은 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "pos_mixed_dissent_hamyeono_majority",
                "반대의견은 가시험법 시행령 제6조가 모법의 위임범위를 벗어나 무효라고 하므로, 다수의견은 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "pos_mixed_dissent_hamyeonseodo_majority",
                "대법관 김모의 반대의견은 가시험법 시행령 제6조가 모법의 위임범위를 벗어나 무효라고 하면서도, 다수의견은 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "pos_mixed_dissent_two_articles_majority",
                "대법관 김모의 반대의견은 가시험법 시행령 제6조가 모법의 위임범위를 벗어나 무효이고 가시험법 시행령 제3조도 무효라고 보나, 다수의견은 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
        ] {
            let faults = prec(tag, yoji);
            assert_eq!(faults.len(), 1, "{tag}: {faults:?}");
            assert_eq!(faults[0]["law"], "002000", "{tag}");
            assert_eq!(faults[0]["art"], 5000, "{tag}");
            assert_eq!(faults[0]["para"], 1, "{tag}");
        }

        // (1-b) 1문장 단위 소수/다수 귀속: 다수절 유효 + 반대절 무효인 한 문장은 오탐하지 않는다
        for (tag, yoji) in [
            (
                "neg_mixed_majority_valid_dissent_void",
                "다수의견은 가시험법 시행령 제5조 제1항이 유효하다고 보나, 반대의견은 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "neg_mixed_majority_valid_dissent_void_banmyeon",
                "다수의견은 가시험법 시행령 제5조 제1항은 적법하다고 보는 반면, 대법관 김모의 반대의견은 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "neg_mixed_majority_valid_other_dissent_void",
                "다수의견은 가시험법 시행령 제5조 제1항은 유효하다고 보나, 반대의견은 가시험법 시행령 제6조가 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
        ] {
            let faults = prec(tag, yoji);
            assert!(faults.is_empty(), "{tag}: {faults:?}");
        }

        // (1-c) 1문장 단위 소수/다수 귀속: 두 조문이 모두 무효인 한 문장(연결 어미로 끊긴 절)에서
        // 두 건 모두 검출한다 (INV-03/INV-10)
        for (tag, yoji) in [
            (
                "pos_two_voids_majority_neungo",
                "다수의견은 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효이고, 가시험법 시행령 제6조도 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "pos_two_voids_majority_neungeumyeo",
                "다수의견은 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효이며, 가시험법 시행령 제6조도 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_two_voids_both_articles_neungo",
                "가시험법 시행령 제5조 제1항 및 제6조는 모두 모법의 위임범위를 벗어나 무효이고, 이 사건 처분은 위법하다.",
            ),
        ] {
            let faults = prec(tag, yoji);
            assert_eq!(faults.len(), 2, "{tag}: {faults:?}");
            let mut arts: Vec<i64> = faults.iter().map(|f| f["art"].as_i64().unwrap()).collect();
            arts.sort();
            assert_eq!(arts, vec![5000, 6000], "{tag}");
        }

        // (2) 대상 주어 관계절 FN (#98 validNB-1): 중 제1항은/중 한도에 관한 부분은/긴 관계절도
        // 근거 조문으로 오인해 누락하지 않고 대상 조문으로 검출한다 (INV-10)
        for (tag, yoji) in [
            (
                "pos_rel_jung_je1hang",
                "가시험법 시행령 제5조가 정한 사항 중 제1항은 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_rel_jung_hanjon_gwanhan_bubun",
                "가시험법 시행령 제5조가 정한 사항 중 한도에 관한 부분은 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_rel_long_sincheongin_gwasepyojun",
                "가시험법 시행령 제5조가 정한 신청인의 과세표준 산정에 관한 부분은 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_rel_long_hanjom_sanjeong",
                "가시험법 시행령 제5조가 정한 한도의 산정기준에 관한 부분은 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_rel_long_sincheong_hanjom",
                "가시험법 시행령 제5조가 정한 신청 한도에 관한 부분은 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_rel_jung_hanjom_jung_je1hang",
                "가시험법 시행령 제5조가 정한 한도 중 제1항은 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_rel_long_poam_gasan_gum",
                "가시험법 시행령 제5조가 정한 과세표준 외 가산금을 포함하도록 한 부분은 모법의 위임범위를 벗어나 무효이다.",
            ),
        ] {
            let faults = prec(tag, yoji);
            assert_eq!(faults.len(), 1, "{tag}: {faults:?}");
            assert_eq!(faults[0]["law"], "002000", "{tag}");
            assert_eq!(faults[0]["art"], 5000, "{tag}");
        }
        // 제5조 제1항이 바로 붙는 형태: 항까지 추출
        let faults_para = prec(
            "pos_rel_long_para_sincheong_hanjom",
            "가시험법 시행령 제5조 제1항이 정한 신청 한도 산정에 관한 사항은 모법의 위임범위를 벗어나 무효이다.",
        );
        assert_eq!(faults_para.len(), 1, "{faults_para:?}");
        assert_eq!(faults_para[0]["law"], "002000");
        assert_eq!(faults_para[0]["art"], 5000);
        assert_eq!(faults_para[0]["para"], 1);

        // (2) 대상 주어 관계절: '중 제2호에 관한 부분은' — 항·호가 있는 조문에서 호 대상을 검출
        let ck_items = Checker::new(
            vec![
                mk_law(serde_json::json!({
                    "id": "001000", "name": "가시험법", "kind": "법률",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [{"code": 10000, "text": "제10조(위임) 세부 기준은 대통령령으로 정한다.", "paras": []}]
                })),
                mk_law(serde_json::json!({
                    "id": "002000", "name": "가시험법 시행령", "kind": "대통령령",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [
                        {"code": 5000, "text": "제5조(한도)", "paras": [
                            {"no": 1, "text": "① 신청 한도는 다음 각 호와 같다.", "items": [
                                {"no": 1, "text": "1. 과세표준"},
                                {"no": 2, "text": "2. 가산금"}
                            ]}
                        ]}
                    ]
                })),
            ],
            "20261225".to_string(),
        );
        let xml_ho = "<PrecService><사건번호>2025두20021</사건번호><선고일자>20250620</선고일자><판결요지>가시험법 시행령 제5조가 정한 사항 중 제2호에 관한 부분은 모법의 위임범위를 벗어나 무효이다.</판결요지></PrecService>";
        let (oho, _) = prec_bytes_tracked(&ck_items, "rel_jung_je2ho", xml_ho.as_bytes()).unwrap();
        assert_eq!(oho.faults.len(), 1, "{:?}", oho.faults);
        assert_eq!(oho.faults[0]["law"], "002000");
        assert_eq!(oho.faults[0]["art"], 5000);

        // (3) 근거표지 수동형 FP (#98 validNB-1): 에서 수권된/위임받은/정해진/규정된,
        // 에 따라·의하여 정해진 한계 등 수동형 근거 표지는 근거 조문을 오탐하지 않고
        // 대상 시행규칙 제4조 1건만 검출한다 (INV-10)
        for (tag, yoji) in [
            (
                "pos_basis_eseo_sukwondoen",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에서 수권된 범위를 넘어 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_basis_e_wiimbateun",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 위임받은 범위를 넘어 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_basis_e_jeonghaejin",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 정해진 한계를 넘어 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_basis_eseo_jeonghaejin",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에서 정해진 한계를 넘어 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_basis_e_gyujeongdoen",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 규정된 범위를 넘어 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_basis_eseo_gyujeongdoen",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에서 규정된 한계를 넘어 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_basis_ttara_jeonghaejin_hanjom",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 따라 정해진 한계를 넘어 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_basis_uihayeo_jeonghaejin_hanjom",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 의하여 정해진 한계를 넘어 모법의 위임범위를 벗어나 무효이다.",
            ),
            (
                "pos_basis_uihayeo_seungin_jeonghan",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 의하여 환경부장관의 승인을 얻어 정한 사항을 넘어 모법의 위임범위를 벗어나 무효이다.",
            ),
        ] {
            let faults = prec(tag, yoji);
            assert_eq!(faults.len(), 1, "{tag}: {faults:?}");
            assert_eq!(faults[0]["law"], "003000", "{tag}");
            assert_eq!(faults[0]["art"], 4000, "{tag}");
        }

        // (3) 회귀 대조: 기존 근거 표지(에서 위임된/가 위임한/가 정한/에 따라 위임된)의 근거 배제 유지
        for (tag, yoji) in [
            (
                "reg_basis_eseo_wiimdoen",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에서 위임된 범위를 벗어나 무효이다.",
            ),
            (
                "reg_basis_ga_wiimhan",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 위임한 범위를 벗어나 무효이다.",
            ),
            (
                "reg_basis_ga_jeonghan_hanjom",
                "가시험법 시행규칙 제4조는 모법의 위임범위 내에서 가시험법 시행령 제3조가 정한 한계를 일탈하여 무효이다.",
            ),
            (
                "reg_basis_ttara_wiimdoen",
                "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 따라 위임된 범위를 벗어나 무효이다.",
            ),
        ] {
            let faults = prec(tag, yoji);
            assert_eq!(faults.len(), 1, "{tag}: {faults:?}");
            assert_eq!(faults[0]["law"], "003000", "{tag}");
            assert_eq!(faults[0]["art"], 4000, "{tag}");
        }

        // (4) 반대의견 속 날짜를 항목 머리표로 오인하지 않는다 (한빈 리뷰 막는 문제 ①):
        // '1999. 1. 29.'의 '1. '이 항목 머리표로 잘려 in_minority가 풀리면 반대의견이
        // 다수의견으로 바뀌어 소극 판시 판례가 오탐된다 (INV-05/INV-10)
        for (tag, pansi, yoji) in [
            (
                "neg_dissent_date_in_paren",
                "가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어난 것인지 여부(소극)",
                "[반대의견] 구 가시험법(1999. 1. 29. 법률 제5703호로 개정되기 전의 것) 제10조의 취지에 비추어 볼 때, 가시험법 시행령 제5조 제1항은 모법에 저촉되고 위임의 한계를 벗어난 규정으로 무효라고 할 것이다.",
            ),
            (
                "neg_dissent_date_inline",
                "",
                "대법관 김모의 반대의견은 1999. 1. 29. 선고된 판례에 따라 가시험법 시행령 제5조 제1항이 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
            (
                "neg_dissent_date_sentence_start",
                "",
                "대법관 김모의 반대의견은 다음과 같다. 1999. 1. 29. 법률 제5703호로 개정되기 전의 가시험법 시행령 제5조 제1항은 모법의 위임범위를 벗어나 무효라고 본다.",
            ),
        ] {
            let xml = format!(
                "<PrecService><사건번호>2025두20022</사건번호><선고일자>20250620</선고일자><판시사항>{pansi}</판시사항><판결요지>{yoji}</판결요지></PrecService>"
            );
            let (od, _) = prec_bytes_tracked(&ck, tag, xml.as_bytes()).unwrap();
            assert!(od.faults.is_empty(), "{tag}: {:?}", od.faults);
        }
    }

    #[test]
    fn m2s3_prec_basis_variants_same_parent_and_reenacted_inv10() {
        // #98 validNB-2: 근거표지 변형 FP, 실사례 리뷰 막는 문제 ②(근거 조문 지목)·
        // ③(선고 뒤 전부개정·내용 불일치 조문의 "아직 있다" 오표기) 회귀 고정 (INV-10)
        let mk_law = |v: serde_json::Value| -> Law {
            let lin: LawIn = serde_json::from_value(v).unwrap();
            compact_law(lin, "20261225", true).unwrap()
        };
        let decree = |base: &str, art5_amend: &str| {
            mk_law(serde_json::json!({
                "id": "002000", "name": "가시험법 시행령", "kind": "대통령령",
                "effective": "20240101", "base_date": base,
                "articles": [
                    {"code": 3000, "text": "제3조(상위기준) 기준을 정한다.", "paras": [
                        {"no": 1, "text": "① 기준은 다음과 같다.", "items": [
                            {"no": 2, "text": "2. 세부 기준", "subs": []}
                        ]}
                    ]},
                    {"code": 5000, "text": format!("제5조(한도) {art5_amend}"), "paras": [
                        {"no": 1, "text": "① 신청 한도는 과세표준 외 가산금까지 포함한다.", "items": []}
                    ]},
                    {"code": 9000, "text": "제9조(통보)", "paras": [
                        {"no": 1, "text": "① 통보하여야 한다.", "items": []},
                        {"no": 2, "text": "② 통보의 효력은 다음과 같다.", "items": []}
                    ]}
                ]
            }))
        };
        let ck = Checker::new(
            vec![
                mk_law(serde_json::json!({
                    "id": "001000", "name": "가시험법", "kind": "법률",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [{"code": 10000, "text": "제10조(위임) 세부 기준은 대통령령으로 정한다.", "paras": []}]
                })),
                decree("20240101", ""),
                mk_law(serde_json::json!({
                    "id": "003000", "name": "가시험법 시행규칙", "kind": "부령",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [
                        {"code": 3000, "text": "제3조(세부기준) 기준을 정한다.", "paras": []},
                        {"code": 4000, "text": "제4조(세부제한) 추가 서류를 요구한다.", "paras": [
                            {"no": 2, "text": "② 단서 규정은 다음과 같다.", "items": []}
                        ]}
                    ]
                })),
                mk_law(serde_json::json!({
                    "id": "005000", "name": "나시험법 시행령", "kind": "대통령령",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [{"code": 9000, "text": "제9조(효력)", "paras": [
                        {"no": 1, "text": "① 효력은 다음과 같다.", "items": []},
                        {"no": 2, "text": "② 효력이 없는 경우는 다음과 같다.", "items": []}
                    ]}]
                })),
                mk_law(serde_json::json!({
                    "id": "006000", "name": "다시험법 시행규칙", "kind": "부령",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [
                        {"code": 3000, "text": "제3조(세부기준) 기준을 정한다.", "paras": []},
                        {"code": 4000, "text": "제4조(세부제한) 추가 서류를 요구한다.", "paras": []}
                    ]
                })),
            ],
            "20261225".to_string(),
        );
        let prec = |ck: &Checker, tag: &str, yoji: &str| -> Vec<Obj> {
            let xml = format!(
                "<PrecService><사건번호>2025두20023</사건번호><선고일자>20250620</선고일자><판결요지>{yoji}</판결요지></PrecService>"
            );
            prec_bytes_tracked(ck, tag, xml.as_bytes())
                .unwrap()
                .0
                .faults
        };

        // (1) 근거표지 변형 FP: 부여된/부여받은, 를 근거로 정한/한, 에 의하여 … 승인을 얻어 정한
        // (2004두14090 문형)은 근거 시행령 제3조를 지목하지 않고 시행규칙 제4조 1건만 낸다
        for (tag, yoji) in [
            ("basis_buyodoen", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에서 부여된 범위를 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_buyobadeun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에서 부여받은 범위를 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeoro_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 근거로 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeoro_han", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 근거로 한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_uigeohan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 의거한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeoro_maryeonhan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 근거로 마련한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeoro_maryeondoen", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 근거로 마련된 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeoro_hayeo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 근거로 하여 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeoro_hayeo_maryeonhan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 근거로 하여 마련한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_uigeohae_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 의거해 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeohae_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 근거해 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeoro_sama_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 근거로 삼아 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeoro_sameun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 근거로 삼은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gichohayeo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초하여 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gichohae_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초해 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gichohan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gichoro_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 기초로 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gichoro_sama_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 기초로 삼아 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gichoro_sameun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 기초로 삼은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gichoreul_dugo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초를 두고 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_giban_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 기반으로 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_todae_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 토대로 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_batang_dugo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 바탕을 두고 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeoro_seoljeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 근거로 설정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeoro_seoljeongdoen", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 근거로 설정된 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_bare_geungeo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 근거 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_uigeohae_seoljeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 의거해 설정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gichohae_seoljeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초해 설정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ttara_seoljeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 따라 설정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeoreul_dugo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 근거를 두고 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_giban_seoljeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 기반으로 설정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gichoreul_dugo_seoljeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초를 두고 설정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_bare_geungeo_seoljeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 근거 설정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_2004du14090", "가시험법 시행령 제3조에 의하여 관계 장관의 승인을 얻어 정한 가시험법 시행규칙 제4조 제2항 단서는 모법의 위임범위를 벗어나 무효이다."),
            ("basis_tongbo_2016du32992", "가시험법 시행령 제9조 제1항에 따른 통보와 관련하여 나시험법 시행령 제9조 제2항은 모법의 위임범위를 벗어나 무효이다."),
            ("basis_tongbo_euihan", "가시험법 시행령 제9조 제1항에 의한 통보와 관련하여 나시험법 시행령 제9조 제2항은 모법의 위임범위를 벗어나 무효이다."),
            ("basis_todaereul_dugo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 토대를 두고 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gibaneul_dugo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기반을 두고 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jun_georo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 준거로 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_seoljeonghae_noeun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 설정해 놓은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_maryeonhae_noeun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 마련해 놓은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gicho_sama_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 기초삼아 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ttara_maryeonhae_noeun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 따라 마련해 놓은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gichoreul_dugo_seoljeongdoen", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초를 두고 설정된 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeoreul_dugo_maryeondoen", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 근거를 두고 마련된 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_batang_sama_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 바탕삼아 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_batangeuro_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 바탕으로 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_batang_sameun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 바탕삼은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_batang_dueo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 바탕을 두어 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jungeo_dugo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 준거를 두고 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jungeohayeo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 준거하여 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jungeohae_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 준거해 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_todae_sameun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 토대삼은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_giban_sameun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 기반삼은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gicho_sameun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 기초삼은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeo_sameun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 근거삼은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_uigeo_sama_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 의거삼아 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_seoljeonghae_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 설정해 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_maryeonhae_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 마련해 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jeonghae_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 정해 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gyujeonghae_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 규정해 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_uigeohayeoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 의거하여서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeohayeoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 근거하여서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gichohayeoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초하여서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeo_dueo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 근거를 두어 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_batang_dugoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 바탕을 두고서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jungeo_sameun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 준거삼은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_uigeo_sameun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 의거삼은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jungeohan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 준거한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gibanhan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기반한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 근거를 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gibanhae_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기반해 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_batanghayeo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 바탕하여 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_batanghae_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 바탕해 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_batanghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 바탕한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_batanghayeoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 바탕하여서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_todaehayeo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 토대하여 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_todaehae_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 토대해 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_todaehan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 토대한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_todaehayeoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 토대하여서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gibanhayeoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기반하여서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gijuneuro_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 기준으로 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gijunsama_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 기준삼아 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gijunsameun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 기준삼은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gijuneuro_sama_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 기준으로 삼아 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gijuneuro_sameun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 기준으로 삼은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_bichueo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 비추어 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_bichwo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 비춰 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jeonjero_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 전제로 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jeonjehan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 전제한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jeonjehayeo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 전제하여 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jeonjehae_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 전제해 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ipgakhayeo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 입각하여 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ipgakhae_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 입각해 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ipgakhan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 입각한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ipgakhayeoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 입각하여서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_maryeonhayeo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 마련하여 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jeonghayeo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 정하여 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gyujeonghayeo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 규정하여 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_seoljeonghayeo_noeun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 설정하여 놓은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_maryeonhayeo_noeun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 마련하여 놓은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jeonghayeo_noeun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 정하여 놓은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gyujeonghayeo_noeun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 규정하여 놓은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_seoljeonghayeo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 설정하여 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ttara_maryeonhayeo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 따라 마련하여 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ttara_jeonghayeo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 따라 정하여 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ttara_gyujeonghayeo_noeun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 따라 규정하여 놓은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ttara_seoljeonghayeo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 따라 설정하여 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeoro_maryeonhayeo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 근거로 마련하여 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_batang_dugo_maryeonhayeo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 바탕을 두고 마련하여 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_eseo_wiimbada_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에서 위임받아 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_wiimhayeo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 위임하여 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_wiimhae_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 위임해 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_wiimhayeoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 위임하여서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_eseo_sugwonbada_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에서 수권받아 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_sugwonhayeo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 수권하여 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_eseo_buyeobada_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에서 부여받아 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_buyeohayeo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 부여하여 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_robuteo_wiimbada_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조로부터 위임받아 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_robuteo_wiimbadeun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조로부터 위임받은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_robuteo_sugwonbada_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조로부터 수권받아 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_robuteo_buyeobada_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조로부터 부여받아 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_wiimbada_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 위임받아 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_wiimbadeun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 위임받은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_sugwonbada_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 수권받아 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_sugwondoen", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 수권된 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gijuneuro_han", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 기준으로 한 상한을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jeonjero_han", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 전제로 한 상한을 넘어 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(8a377d12) 1: '받아서' 패러다임 — basis 쪽은 접두 매칭으로 이미
            // 제외되지만 target 관형절 인식과의 대칭을 고정한다 (INV-10)
            ("basis_eseo_wiimbadaseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에서 위임받아서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_robuteo_wiimbadaseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조로부터 위임받아서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_wiimbadaseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 위임받아서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_eseo_sugwonbadaseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에서 수권받아서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_robuteo_sugwonbadaseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조로부터 수권받아서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_sugwonbadaseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 수권받아서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_eseo_buyeobadaseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에서 부여받아서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_robuteo_buyeobadaseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조로부터 부여받아서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_buyeobadaseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 부여받아서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(8a377d12) 2: 전제삼아/전제삼은/전제하고(서) basis 오탐 해소
            ("basis_jeonjesama_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 전제삼아 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jeonjesameun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 전제삼은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jeonjehago_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 전제하고 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_jeonjehagoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 전제하고서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(8a377d12) 3: 정하여서/마련하여서/규정하여서/설정하여서 둔/놓은 basis 오탐 해소
            ("basis_jeonghayeo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 정하여서 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_maryeonhayeo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 마련하여서 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gyujeonghayeo_noeun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 규정하여서 놓은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_seoljeonghayeo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 설정하여서 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(8a377d12) 4: 에+위임/수권/부여 패러다임 누락 basis 오탐 해소
            ("basis_e_buyeobadeun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 부여받은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_buyeodoin", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 부여된 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_wiimhayeo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 위임하여 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_sugwonhayeo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 수권하여 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_buyeohayeo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 부여하여 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_wiimhayeoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 위임하여서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_wiimhae_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 위임해 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_sugwonhae_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 수권해 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_buyeohae_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 부여해 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(8a377d12) 5: 준하여/준해/준한 basis 오탐 해소
            ("basis_e_junhayeo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 준하여 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_junhae_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 준해 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_junhan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 준한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(8a377d12) 6: 종결 동사 '본' 비대칭 — 전제로 본/기준으로 본 basis 오탐 해소
            ("basis_jeonjero_bon", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 전제로 본 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_gijuneuro_bon", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 기준으로 본 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(c5ea7a5d) 2: 에+기초/입각/준거/의거/기반/바탕/토대/준+하고(서) basis 오탐 해소
            ("basis_e_gichohago_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초하고 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_gichohagoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초하고서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_ipgakhago_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 입각하고 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_ipgakhagoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 입각하고서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_jungeohago_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 준거하고 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_jungeohagoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 준거하고서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_uigeohago_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 의거하고 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_uigeohagoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 의거하고서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_gibanhago_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기반하고 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_gibanhagoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기반하고서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_batanghago_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 바탕하고 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_batanghagoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 바탕하고서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_todaehago_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 토대하고 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_todaehagoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 토대하고서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_junhago_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 준하고 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_junhagoseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 준하고서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(c5ea7a5d) 3: 정하여(서)/정해/마련하여 + 따로/별도로 + 둔/놓은 basis 오탐 해소
            ("basis_ga_jeonghayeo_ttaro_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 정하여서 따로 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_jeongha_ttaro_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 정하여 따로 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_jeonghae_ttaro_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 정해 따로 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_maryeonhayeo_byeoldoro_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 마련하여 별도로 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_jeonghayeo_byeoldoro_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 정하여서 별도로 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_gyujeonghayeo_ttaro_noeun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 규정하여서 따로 놓은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_seoljeonghayeo_byeoldoro_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 설정하여서 별도로 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_maryeonha_ttaro_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 마련하여 따로 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_jeonghae_byeoldoro_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 정해 별도로 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(5884b6cf) 1: 에+하면서 basis 오탐 해소 (대상 보존 대조는 아래 target)
            ("basis_e_gichohamyeonseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초하면서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_ipgakhamyeonseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 입각하면서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_jungeohamyeonseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 준거하면서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_uigeohamyeonseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 의거하면서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_gibanhamyeonseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기반하면서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_batanghamyeonseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 바탕하면서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_todaehamyeonseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 토대하면서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_junhamyeonseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 준하면서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_wiimhamyeonseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 위임하면서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_sugwonhamyeonseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 수권하면서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_buyeohamyeonseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 부여하면서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_geungeohamyeonseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 근거하면서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_jeonghamyeonseo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 정하면서 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_gyujeonghamyeonseo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 규정하면서 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_wiimhamyeonseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 위임하면서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_reul_jeonjehamyeonseo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 전제하면서 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(5884b6cf) 2: 정하여/마련하여 + 따로이/별도 + 둔/놓은 basis 오탐 해소
            ("basis_ga_jeongha_ttaroi_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 정하여 따로이 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_jeongha_byeoldo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 정하여 별도 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_jeonghayeoseo_ttaroi_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 정하여서 따로이 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_maryeonha_byeoldo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 마련하여 별도 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_jeonghae_ttaroi_noeun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 정해 따로이 놓은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_gyujeongha_byeoldo_noeun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 규정하여 별도 놓은 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_seoljeonghayeoseo_ttaroi_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 설정하여서 따로이 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_maryeonhayeoseo_byeoldo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 마련하여서 별도 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_jeongha_ttaroi_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 정하여 따로이 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_geungeoro_jeongha_byeoldo_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 근거로 정하여 별도 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(5884b6cf) 3: 하고는 basis 배제 유지 대조 (target 미탐 해소와 쌍)
            ("basis_e_gichohagoneun_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초하고는 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_geungeohagoneun_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 근거하고는 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_wiimhagoneun_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 위임하고는 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_reul_jeonjehagoneun_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조를 전제하고는 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_ga_jeonghagoneun_dun", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조가 정하고는 둔 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_gichoreul_dugoneun_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초를 두고는 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_robuteo_wiimhagoneun_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조로부터 위임하고는 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_gichohagodo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초하고도 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_gichohamyeonseodo_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초하면서도 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_gichohamyeonseoneun_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초하면서는 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
            ("basis_e_gichohagoseoneun_jeonghan", "가시험법 시행규칙 제4조는 가시험법 시행령 제3조에 기초하고서는 정한 기준을 넘어 모법의 위임범위를 벗어나 무효이다."),
        ] {
            let faults = prec(&ck, tag, yoji);
            assert_eq!(faults.len(), 1, "{tag}: {faults:?}");
            assert_ne!(faults[0]["law"], "002000", "{tag}: 근거 시행령 지목 금지");
        }

        // (2) 대상 주어 관형절 보존: 부여된/에 따른 뒤 머리 명사구가 주제 조사로 끝나면 대상이다
        for (tag, yoji) in [
            ("target_buyodoen", "가시험법 시행령 제5조에서 부여된 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ttareun", "가시험법 시행령 제5조에 따른 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_uigeohan", "가시험법 시행령 제5조에 의거한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeoro_maryeonhan", "가시험법 시행령 제5조를 근거로 마련한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeoro_maryeondoen", "가시험법 시행령 제5조를 근거로 마련된 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_uigeohayeo_jeonghan", "가시험법 시행령 제5조에 의거하여 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeoro_hayeo_jeonghan", "가시험법 시행령 제5조를 근거로 하여 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_uigeohae_jeonghan", "가시험법 시행령 제5조에 의거해 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeohae_jeonghan", "가시험법 시행령 제5조에 근거해 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeoro_sama_jeonghan", "가시험법 시행령 제5조를 근거로 삼아 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeoro_sameun", "가시험법 시행령 제5조를 근거로 삼은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gichohayeo_jeonghan", "가시험법 시행령 제5조에 기초하여 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gichohae_jeonghan", "가시험법 시행령 제5조에 기초해 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gichohan", "가시험법 시행령 제5조에 기초한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gichoro_jeonghan", "가시험법 시행령 제5조를 기초로 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gichoro_sama_jeonghan", "가시험법 시행령 제5조를 기초로 삼아 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gichoro_sameun", "가시험법 시행령 제5조를 기초로 삼은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gichoreul_dugo_jeonghan", "가시험법 시행령 제5조에 기초를 두고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_giban_jeonghan", "가시험법 시행령 제5조를 기반으로 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_todae_jeonghan", "가시험법 시행령 제5조를 토대로 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_batang_dugo_jeonghan", "가시험법 시행령 제5조에 바탕을 두고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeoro_seoljeonghan", "가시험법 시행령 제5조를 근거로 설정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeoro_seoljeongdoen", "가시험법 시행령 제5조를 근거로 설정된 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_bare_geungeo_jeonghan", "가시험법 시행령 제5조에 근거 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_uigeohae_seoljeonghan", "가시험법 시행령 제5조에 의거해 설정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gichohae_seoljeonghan", "가시험법 시행령 제5조에 기초해 설정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ttara_seoljeonghan", "가시험법 시행령 제5조에 따라 설정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeoreul_dugo_jeonghan", "가시험법 시행령 제5조에 근거를 두고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_giban_seoljeonghan", "가시험법 시행령 제5조를 기반으로 설정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gichoreul_dugo_seoljeonghan", "가시험법 시행령 제5조에 기초를 두고 설정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_bare_geungeo_seoljeonghan", "가시험법 시행령 제5조에 근거 설정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_todaereul_dugo_jeonghan", "가시험법 시행령 제5조에 토대를 두고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gibaneul_dugo_jeonghan", "가시험법 시행령 제5조에 기반을 두고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jun_georo_jeonghan", "가시험법 시행령 제5조를 준거로 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_seoljeonghae_noeun", "가시험법 시행령 제5조가 설정해 놓은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_maryeonhae_noeun", "가시험법 시행령 제5조가 마련해 놓은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gicho_sama_jeonghan", "가시험법 시행령 제5조를 기초삼아 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ttara_maryeonhae_noeun", "가시험법 시행령 제5조에 따라 마련해 놓은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gichoreul_dugo_seoljeongdoen", "가시험법 시행령 제5조에 기초를 두고 설정된 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeoreul_dugo_maryeondoen", "가시험법 시행령 제5조에 근거를 두고 마련된 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_batang_sama_jeonghan", "가시험법 시행령 제5조를 바탕삼아 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_batangeuro_jeonghan", "가시험법 시행령 제5조를 바탕으로 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_batang_sameun", "가시험법 시행령 제5조를 바탕삼은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_batang_dueo_jeonghan", "가시험법 시행령 제5조에 바탕을 두어 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jungeo_dugo_jeonghan", "가시험법 시행령 제5조에 준거를 두고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jungeohayeo_jeonghan", "가시험법 시행령 제5조에 준거하여 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jungeohae_jeonghan", "가시험법 시행령 제5조에 준거해 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_todae_sameun", "가시험법 시행령 제5조를 토대삼은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_giban_sameun", "가시험법 시행령 제5조를 기반삼은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gicho_sameun", "가시험법 시행령 제5조를 기초삼은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeo_sameun", "가시험법 시행령 제5조를 근거삼은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_uigeo_sama_jeonghan", "가시험법 시행령 제5조를 의거삼아 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_seoljeonghae_dun", "가시험법 시행령 제5조가 설정해 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_maryeonhae_dun", "가시험법 시행령 제5조가 마련해 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jeonghae_dun", "가시험법 시행령 제5조가 정해 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gyujeonghae_dun", "가시험법 시행령 제5조가 규정해 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_uigeohayeoseo_jeonghan", "가시험법 시행령 제5조에 의거하여서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeohayeoseo_jeonghan", "가시험법 시행령 제5조에 근거하여서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gichohayeoseo_jeonghan", "가시험법 시행령 제5조에 기초하여서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeo_dueo_jeonghan", "가시험법 시행령 제5조에 근거를 두어 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_batang_dugoseo_jeonghan", "가시험법 시행령 제5조에 바탕을 두고서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jungeo_sameun", "가시험법 시행령 제5조를 준거삼은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_uigeo_sameun", "가시험법 시행령 제5조를 의거삼은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jungeohan", "가시험법 시행령 제5조에 준거한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gibanhan", "가시험법 시행령 제5조에 기반한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeo_dun", "가시험법 시행령 제5조에 근거를 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gibanhae_jeonghan", "가시험법 시행령 제5조에 기반해 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_batanghayeo_jeonghan", "가시험법 시행령 제5조에 바탕하여 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_batanghae_jeonghan", "가시험법 시행령 제5조에 바탕해 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_batanghan", "가시험법 시행령 제5조에 바탕한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_batanghayeoseo_jeonghan", "가시험법 시행령 제5조에 바탕하여서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_todaehayeo_jeonghan", "가시험법 시행령 제5조에 토대하여 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_todaehae_jeonghan", "가시험법 시행령 제5조에 토대해 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_todaehan", "가시험법 시행령 제5조에 토대한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_todaehayeoseo_jeonghan", "가시험법 시행령 제5조에 토대하여서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gibanhayeoseo_jeonghan", "가시험법 시행령 제5조에 기반하여서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gijuneuro_jeonghan", "가시험법 시행령 제5조를 기준으로 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gijunsama_jeonghan", "가시험법 시행령 제5조를 기준삼아 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gijunsameun", "가시험법 시행령 제5조를 기준삼은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gijuneuro_sama_jeonghan", "가시험법 시행령 제5조를 기준으로 삼아 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gijuneuro_sameun", "가시험법 시행령 제5조를 기준으로 삼은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_bichueo_jeonghan", "가시험법 시행령 제5조에 비추어 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_bichwo_jeonghan", "가시험법 시행령 제5조에 비춰 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jeonjero_jeonghan", "가시험법 시행령 제5조를 전제로 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jeonjehan", "가시험법 시행령 제5조를 전제한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jeonjehayeo_jeonghan", "가시험법 시행령 제5조를 전제하여 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jeonjehae_jeonghan", "가시험법 시행령 제5조를 전제해 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ipgakhayeo_jeonghan", "가시험법 시행령 제5조에 입각하여 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ipgakhae_jeonghan", "가시험법 시행령 제5조에 입각해 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ipgakhan", "가시험법 시행령 제5조에 입각한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ipgakhayeoseo_jeonghan", "가시험법 시행령 제5조에 입각하여서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_maryeonhayeo_dun", "가시험법 시행령 제5조가 마련하여 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jeonghayeo_dun", "가시험법 시행령 제5조가 정하여 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gyujeonghayeo_dun", "가시험법 시행령 제5조가 규정하여 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_seoljeonghayeo_noeun", "가시험법 시행령 제5조가 설정하여 놓은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_maryeonhayeo_noeun", "가시험법 시행령 제5조가 마련하여 놓은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jeonghayeo_noeun", "가시험법 시행령 제5조가 정하여 놓은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gyujeonghayeo_noeun", "가시험법 시행령 제5조가 규정하여 놓은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_seoljeonghayeo_dun", "가시험법 시행령 제5조가 설정하여 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ttara_maryeonhayeo_dun", "가시험법 시행령 제5조에 따라 마련하여 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ttara_jeonghayeo_dun", "가시험법 시행령 제5조에 따라 정하여 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ttara_gyujeonghayeo_noeun", "가시험법 시행령 제5조에 따라 규정하여 놓은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ttara_seoljeonghayeo_dun", "가시험법 시행령 제5조에 따라 설정하여 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeoro_maryeonhayeo_dun", "가시험법 시행령 제5조를 근거로 마련하여 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_batang_dugo_maryeonhayeo_dun", "가시험법 시행령 제5조에 바탕을 두고 마련하여 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_eseo_wiimbada_jeonghan", "가시험법 시행령 제5조에서 위임받아 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_wiimhayeo_jeonghan", "가시험법 시행령 제5조가 위임하여 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_wiimhae_jeonghan", "가시험법 시행령 제5조가 위임해 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_wiimhayeoseo_jeonghan", "가시험법 시행령 제5조가 위임하여서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_eseo_sugwonbada_jeonghan", "가시험법 시행령 제5조에서 수권받아 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_sugwonhayeo_jeonghan", "가시험법 시행령 제5조가 수권하여 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_eseo_buyeobada_jeonghan", "가시험법 시행령 제5조에서 부여받아 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_buyeohayeo_jeonghan", "가시험법 시행령 제5조가 부여하여 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_robuteo_wiimbada_jeonghan", "가시험법 시행령 제5조로부터 위임받아 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_robuteo_wiimbadeun", "가시험법 시행령 제5조로부터 위임받은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_robuteo_sugwonbada_jeonghan", "가시험법 시행령 제5조로부터 수권받아 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_robuteo_buyeobada_jeonghan", "가시험법 시행령 제5조로부터 부여받아 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_wiimbada_jeonghan", "가시험법 시행령 제5조에 위임받아 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_wiimbadeun", "가시험법 시행령 제5조에 위임받은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_sugwonbada_jeonghan", "가시험법 시행령 제5조에 수권받아 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_sugwondoen", "가시험법 시행령 제5조에 수권된 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gijuneuro_han", "가시험법 시행령 제5조를 기준으로 한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jeonjero_han", "가시험법 시행령 제5조를 전제로 한 한도는 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(8a377d12) 1: 받아서 target 관형절 미탐 해소 (제5조에서/로부터/에 위임·수권·부여받아서 정한 한도)
            ("target_eseo_wiimbadaseo_jeonghan", "가시험법 시행령 제5조에서 위임받아서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_robuteo_wiimbadaseo_jeonghan", "가시험법 시행령 제5조로부터 위임받아서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_wiimbadaseo_jeonghan", "가시험법 시행령 제5조에 위임받아서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_eseo_sugwonbadaseo_jeonghan", "가시험법 시행령 제5조에서 수권받아서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_robuteo_sugwonbadaseo_jeonghan", "가시험법 시행령 제5조로부터 수권받아서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_sugwonbadaseo_jeonghan", "가시험법 시행령 제5조에 수권받아서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_eseo_buyeobadaseo_jeonghan", "가시험법 시행령 제5조에서 부여받아서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_robuteo_buyeobadaseo_jeonghan", "가시험법 시행령 제5조로부터 부여받아서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_buyeobadaseo_jeonghan", "가시험법 시행령 제5조에 부여받아서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(8a377d12) 2: 전제삼아/전제삼은/전제하고(서) target 보존 대조
            ("target_jeonjesama_jeonghan", "가시험법 시행령 제5조를 전제삼아 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jeonjesameun", "가시험법 시행령 제5조를 전제삼은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jeonjehago_jeonghan", "가시험법 시행령 제5조를 전제하고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jeonjehagoseo_jeonghan", "가시험법 시행령 제5조를 전제하고서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(8a377d12) 3: 따라 정하여서 둔 등 target 미탐 해소 + '가' 주어 대조
            ("target_ttara_jeonghayeo_dun", "가시험법 시행령 제5조에 따라 정하여서 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ttara_maryeonhayeo_dun", "가시험법 시행령 제5조에 따라 마련하여서 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ttara_gyujeonghayeo_noeun", "가시험법 시행령 제5조에 따라 규정하여서 놓은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ttara_seoljeonghayeo_dun", "가시험법 시행령 제5조에 따라 설정하여서 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_jeonghayeo_dun", "가시험법 시행령 제5조가 정하여서 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_maryeonhayeo_dun", "가시험법 시행령 제5조가 마련하여서 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(8a377d12) 4: 에+위임/수권/부여 패러다임 target 보존 대조
            ("target_e_buyeobadeun", "가시험법 시행령 제5조에 부여받은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_buyeodoin", "가시험법 시행령 제5조에 부여된 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_wiimhayeo_jeonghan", "가시험법 시행령 제5조에 위임하여 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_sugwonhayeo_jeonghan", "가시험법 시행령 제5조에 수권하여 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_buyeohayeo_jeonghan", "가시험법 시행령 제5조에 부여하여 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_wiimhayeoseo_jeonghan", "가시험법 시행령 제5조에 위임하여서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_wiimhae_jeonghan", "가시험법 시행령 제5조에 위임해 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_sugwonhae_jeonghan", "가시험법 시행령 제5조에 수권해 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_buyeohae_jeonghan", "가시험법 시행령 제5조에 부여해 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(8a377d12) 5: 준하여/준해/준한 target 보존 대조
            ("target_e_junhayeo_jeonghan", "가시험법 시행령 제5조에 준하여 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_junhae_jeonghan", "가시험법 시행령 제5조에 준해 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_junhan", "가시험법 시행령 제5조에 준한 한도는 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(8a377d12) 6: 종결 동사 본/둔 target 미탐 해소 + 전제로 본/기준으로 본 대조
            ("target_bichueo_bon", "가시험법 시행령 제5조에 비추어 본 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_bichwo_bon", "가시험법 시행령 제5조에 비춰 본 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeohae_bon", "가시험법 시행령 제5조에 근거해 본 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ipgakhayeo_bon", "가시험법 시행령 제5조에 입각하여 본 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeohayeo_dun", "가시험법 시행령 제5조에 근거하여 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_uigeohayeo_dun", "가시험법 시행령 제5조에 의거하여 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_jeonjero_bon", "가시험법 시행령 제5조를 전제로 본 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_gijuneuro_bon", "가시험법 시행령 제5조를 기준으로 본 한도는 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(c5ea7a5d) 1: 에+위임/수권/부여/근거+하고(서) target 관형절 미탐 해소
            ("target_e_wiimhago_jeonghan", "가시험법 시행령 제5조에 위임하고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_wiimhagoseo_jeonghan", "가시험법 시행령 제5조에 위임하고서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_sugwonhago_jeonghan", "가시험법 시행령 제5조에 수권하고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_sugwonhagoseo_jeonghan", "가시험법 시행령 제5조에 수권하고서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_buyeohago_jeonghan", "가시험법 시행령 제5조에 부여하고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_buyeohagoseo_jeonghan", "가시험법 시행령 제5조에 부여하고서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_geungeohago_jeonghan", "가시험법 시행령 제5조에 근거하고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_geungeohagoseo_jeonghan", "가시험법 시행령 제5조에 근거하고서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(c5ea7a5d) 2: 에+기초/입각/준거/의거/기반/바탕/토대/준+하고(서) target 보존 대조
            ("target_e_gichohago_jeonghan", "가시험법 시행령 제5조에 기초하고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_gichohagoseo_jeonghan", "가시험법 시행령 제5조에 기초하고서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_ipgakhago_jeonghan", "가시험법 시행령 제5조에 입각하고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_ipgakhagoseo_jeonghan", "가시험법 시행령 제5조에 입각하고서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_jungeohago_jeonghan", "가시험법 시행령 제5조에 준거하고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_jungeohagoseo_jeonghan", "가시험법 시행령 제5조에 준거하고서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_uigeohago_jeonghan", "가시험법 시행령 제5조에 의거하고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_uigeohagoseo_jeonghan", "가시험법 시행령 제5조에 의거하고서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_gibanhago_jeonghan", "가시험법 시행령 제5조에 기반하고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_gibanhagoseo_jeonghan", "가시험법 시행령 제5조에 기반하고서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_batanghago_jeonghan", "가시험법 시행령 제5조에 바탕하고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_batanghagoseo_jeonghan", "가시험법 시행령 제5조에 바탕하고서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_todaehago_jeonghan", "가시험법 시행령 제5조에 토대하고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_todaehagoseo_jeonghan", "가시험법 시행령 제5조에 토대하고서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_junhago_jeonghan", "가시험법 시행령 제5조에 준하고 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_junhagoseo_jeonghan", "가시험법 시행령 제5조에 준하고서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(c5ea7a5d) 3: 정하여(서)/정해/마련하여 + 따로/별도로 + 둔/놓은 target 보존 대조
            ("target_ga_jeonghayeo_ttaro_dun", "가시험법 시행령 제5조가 정하여서 따로 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_jeongha_ttaro_dun", "가시험법 시행령 제5조가 정하여 따로 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_jeonghae_ttaro_dun", "가시험법 시행령 제5조가 정해 따로 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_maryeonhayeo_byeoldoro_dun", "가시험법 시행령 제5조가 마련하여 별도로 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_jeonghayeo_byeoldoro_dun", "가시험법 시행령 제5조가 정하여서 별도로 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_gyujeonghayeo_ttaro_noeun", "가시험법 시행령 제5조가 규정하여서 따로 놓은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_seoljeonghayeo_byeoldoro_dun", "가시험법 시행령 제5조가 설정하여서 별도로 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_maryeonha_ttaro_dun", "가시험법 시행령 제5조가 마련하여 따로 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_jeonghae_byeoldoro_dun", "가시험법 시행령 제5조가 정해 별도로 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(5884b6cf) 1: 에+하면서 target 보존 대조
            ("target_e_gichohamyeonseo_jeonghan", "가시험법 시행령 제5조에 기초하면서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_ipgakhamyeonseo_jeonghan", "가시험법 시행령 제5조에 입각하면서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_jungeohamyeonseo_jeonghan", "가시험법 시행령 제5조에 준거하면서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_uigeohamyeonseo_jeonghan", "가시험법 시행령 제5조에 의거하면서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_gibanhamyeonseo_jeonghan", "가시험법 시행령 제5조에 기반하면서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_batanghamyeonseo_jeonghan", "가시험법 시행령 제5조에 바탕하면서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_todaehamyeonseo_jeonghan", "가시험법 시행령 제5조에 토대하면서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_junhamyeonseo_jeonghan", "가시험법 시행령 제5조에 준하면서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_wiimhamyeonseo_jeonghan", "가시험법 시행령 제5조에 위임하면서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_sugwonhamyeonseo_jeonghan", "가시험법 시행령 제5조에 수권하면서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_buyeohamyeonseo_jeonghan", "가시험법 시행령 제5조에 부여하면서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_geungeohamyeonseo_jeonghan", "가시험법 시행령 제5조에 근거하면서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_jeonghamyeonseo_dun", "가시험법 시행령 제5조가 정하면서 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_gyujeonghamyeonseo_dun", "가시험법 시행령 제5조가 규정하면서 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_wiimhamyeonseo_jeonghan", "가시험법 시행령 제5조가 위임하면서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_reul_jeonjehamyeonseo_jeonghan", "가시험법 시행령 제5조를 전제하면서 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(5884b6cf) 2: 정하여/마련하여 + 따로이/별도 + 둔/놓은 target 보존 대조
            ("target_ga_jeongha_ttaroi_dun", "가시험법 시행령 제5조가 정하여 따로이 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_jeongha_byeoldo_dun", "가시험법 시행령 제5조가 정하여 별도 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_jeonghayeoseo_ttaroi_dun", "가시험법 시행령 제5조가 정하여서 따로이 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_maryeonha_byeoldo_dun", "가시험법 시행령 제5조가 마련하여 별도 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_jeonghae_ttaroi_noeun", "가시험법 시행령 제5조가 정해 따로이 놓은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_gyujeongha_byeoldo_noeun", "가시험법 시행령 제5조가 규정하여 별도 놓은 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_seoljeonghayeoseo_ttaroi_dun", "가시험법 시행령 제5조가 설정하여서 따로이 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_maryeonhayeoseo_byeoldo_dun", "가시험법 시행령 제5조가 마련하여서 별도 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_jeongha_ttaroi_dun", "가시험법 시행령 제5조에 정하여 따로이 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_geungeoro_jeongha_byeoldo_dun", "가시험법 시행령 제5조를 근거로 정하여 별도 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            // #98 validNB(5884b6cf) 3: 에+하고는 target 관형절 미탐 해소
            ("target_e_gichohagoneun_jeonghan", "가시험법 시행령 제5조에 기초하고는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_ipgakhagoneun_jeonghan", "가시험법 시행령 제5조에 입각하고는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_jungeohagoneun_jeonghan", "가시험법 시행령 제5조에 준거하고는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_uigeohagoneun_jeonghan", "가시험법 시행령 제5조에 의거하고는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_gibanhagoneun_jeonghan", "가시험법 시행령 제5조에 기반하고는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_batanghagoneun_jeonghan", "가시험법 시행령 제5조에 바탕하고는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_todaehagoneun_jeonghan", "가시험법 시행령 제5조에 토대하고는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_junhagoneun_jeonghan", "가시험법 시행령 제5조에 준하고는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_wiimhagoneun_jeonghan", "가시험법 시행령 제5조에 위임하고는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_sugwonhagoneun_jeonghan", "가시험법 시행령 제5조에 수권하고는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_buyeohagoneun_jeonghan", "가시험법 시행령 제5조에 부여하고는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_geungeohagoneun_jeonghan", "가시험법 시행령 제5조에 근거하고는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_jeonghagoneun_dun", "가시험법 시행령 제5조가 정하고는 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_gyujeonghagoneun_dun", "가시험법 시행령 제5조가 규정하고는 둔 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_ga_wiimhagoneun_jeonghan", "가시험법 시행령 제5조가 위임하고는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_reul_jeonjehagoneun_jeonghan", "가시험법 시행령 제5조를 전제하고는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_robuteo_wiimhagoneun_jeonghan", "가시험법 시행령 제5조로부터 위임하고는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_gichoreul_dugoneun_jeonghan", "가시험법 시행령 제5조에 기초를 두고는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_gichohagodo_jeonghan", "가시험법 시행령 제5조에 기초하고도 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_gichohamyeonseodo_jeonghan", "가시험법 시행령 제5조에 기초하면서도 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_gichohamyeonseoneun_jeonghan", "가시험법 시행령 제5조에 기초하면서는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
            ("target_e_gichohagoseoneun_jeonghan", "가시험법 시행령 제5조에 기초하고서는 정한 한도는 모법의 위임범위를 벗어나 무효이다."),
        ] {
            let faults = prec(&ck, tag, yoji);
            assert_eq!(faults.len(), 1, "{tag}: {faults:?}");
            assert_eq!(faults[0]["law"], "002000", "{tag}");
            assert_eq!(faults[0]["art"], 5000, "{tag}");
        }

        // (2b) 음성 대조 (#98 validNB 8a377d12): 새 표지가 들어간 문장이라도
        // 무효 판시가 아니면(단순 서술) fault를 내지 않는다 (INV-10)
        for (tag, yoji) in [
            (
                "neg_v1_marker_no_void",
                "가시험법 시행령 제5조에서 위임받아서 정한 한도는 검토 대상이다.",
            ),
            (
                "neg_v2_marker_no_void",
                "가시험법 시행령 제3조를 전제하고 정한 기준을 검토하였다.",
            ),
            (
                "neg_v3_marker_no_void",
                "가시험법 시행령 제3조가 정하여서 둔 기준은 참고 자료이다.",
            ),
            (
                "neg_v4_marker_no_void",
                "가시험법 시행령 제3조에 부여받은 기준을 검토 대상으로 삼았다.",
            ),
            (
                "neg_v5_marker_no_void",
                "가시험법 시행령 제3조에 준하여 정한 기준을 검토하였다.",
            ),
            (
                "neg_v6_marker_no_void",
                "가시험법 시행령 제5조에 비추어 본 한도는 타당하다.",
            ),
            // #98 validNB(c5ea7a5d): 새 표지(하고/따로·별도로 둔)도 무효 판시가 아니면 fault 없음
            (
                "neg_v7_wiimhago_no_void",
                "가시험법 시행령 제5조에 위임하고 정한 한도는 검토 대상이다.",
            ),
            (
                "neg_v8_gichohago_no_void",
                "가시험법 시행령 제3조에 기초하고 정한 기준을 검토하였다.",
            ),
            (
                "neg_v9_ttaro_dun_no_void",
                "가시험법 시행령 제3조가 정하여서 따로 둔 기준은 참고 자료이다.",
            ),
            (
                "neg_v10_geungeohago_no_void",
                "가시험법 시행령 제3조에 근거하고 정한 기준을 검토하였다.",
            ),
            // #98 validNB(5884b6cf): 새 표지(하면서/따로이·별도 둔/하고는)도 무효 판시가 아니면 fault 없음
            (
                "neg_v11_gichohamyeonseo_no_void",
                "가시험법 시행령 제3조에 기초하면서 정한 기준을 검토하였다.",
            ),
            (
                "neg_v12_ttaroi_dun_no_void",
                "가시험법 시행령 제3조가 정하여 따로이 둔 기준은 참고 자료이다.",
            ),
            (
                "neg_v13_gichohagoneun_no_void",
                "가시험법 시행령 제5조에 기초하고는 정한 한도는 검토 대상이다.",
            ),
            (
                "neg_v14_byeoldo_dun_no_void",
                "가시험법 시행령 제3조가 정하여 별도 둔 기준은 참고 자료이다.",
            ),
        ] {
            let faults = prec(&ck, tag, yoji);
            assert!(faults.is_empty(), "{tag}: {faults:?}");
        }

        // (3) 같은법시행령 (92누12988): 직전 시행규칙에 붙이지 않고 모법 어간으로 풀며,
        // 풀지 못하면 버린다. 어느 경우든 시행규칙 제3조를 지목하지 않는다
        let faults = prec(&ck, "same_parent_resolved",
            "가시험법 시행규칙 제4조는 같은법시행령 제3조 제1항 제2호의 위임범위를 벗어나 무효이다.");
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert_eq!(faults[0]["law"], "003000");
        assert_eq!(faults[0]["art"], 4000);
        let faults = prec(
            &ck,
            "same_parent_unresolved",
            "다시험법 시행규칙 제4조는 같은법시행령 제3조의 위임범위를 벗어나 무효이다.",
        );
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert_eq!(faults[0]["law"], "006000");
        assert_eq!(faults[0]["art"], 4000);
        // 나열형: 같은법시행령 조문이 대상 절에 직접 나열되면 시행령으로 풀어 지목하고,
        // 풀지 못하면 시행규칙 조문으로 붙이지 않고 버린다 (carryover 격리)
        let faults = prec(
            &ck,
            "same_parent_enumerated",
            "가시험법 시행규칙 제4조 및 같은법시행령 제3조는 모법의 위임범위를 벗어나 무효이다.",
        );
        assert_eq!(faults.len(), 2, "{faults:?}");
        assert!(
            faults
                .iter()
                .any(|f| f["law"] == "003000" && f["art"] == 4000),
            "{faults:?}"
        );
        assert!(
            faults
                .iter()
                .any(|f| f["law"] == "002000" && f["art"] == 3000),
            "{faults:?}"
        );
        let faults = prec(
            &ck,
            "same_parent_enumerated_unresolved",
            "다시험법 시행규칙 제4조 및 같은법시행령 제3조는 모법의 위임범위를 벗어나 무효이다.",
        );
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert_eq!(faults[0]["law"], "006000");
        assert_eq!(faults[0]["art"], 4000);

        // (4) 선고 뒤 전부개정(base_date > 선고일)은 내지 않는다 (막는 문제 ③)
        let ck_reenacted = Checker::new(vec![decree("20260101", "")], "20261225".to_string());
        let faults = prec(
            &ck_reenacted,
            "reenacted_after",
            "가시험법 시행령 제5조 제1항은 모법의 위임범위를 벗어나 무효이다.",
        );
        assert!(
            faults.is_empty(),
            "전부개정 뒤 같은 번호 조문은 내지 않음: {faults:?}"
        );
        let faults = prec(
            &ck_reenacted,
            "reenacted_title_match_still_suppressed",
            "가시험법 시행령 제5조 제1항의 한도 규정은 모법의 위임범위를 벗어나 무효이다.",
        );
        assert!(
            faults.is_empty(),
            "전부개정 뒤에는 제목이 맞아도 내지 않음: {faults:?}"
        );

        // (5) 선고 뒤 개정 표지가 있으면 제목·판시 문구 일치가 확인될 때만 낸다
        let ck_amended = Checker::new(
            vec![decree("20240101", "<개정 2026. 1. 10.>")],
            "20261225".to_string(),
        );
        let faults = prec(
            &ck_amended,
            "amended_no_match",
            "가시험법 시행령 제5조 제1항은 모법의 위임범위를 벗어나 무효이다.",
        );
        assert!(
            faults.is_empty(),
            "개정 뒤 내용 불일치·미확인 조문은 내지 않음: {faults:?}"
        );
        let faults = prec(
            &ck_amended,
            "amended_title_match",
            "가시험법 시행령 제5조 제1항의 한도 규정은 모법의 위임범위를 벗어나 무효이다.",
        );
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert_eq!(faults[0]["kind"], "ultraViresAmendedAfter");
        let faults = prec(&ck_amended, "amended_phrase_match",
            "가시험법 시행령 제5조 제1항 ‘신청 한도는 과세표준 외 가산금까지 포함한다’는 모법의 위임범위를 벗어나 무효이다.");
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert_eq!(faults[0]["kind"], "ultraViresAmendedAfter");
    }

    #[test]
    fn m2s3_prec_validnb5_double_neg_and_basis_target_symmetry_inv10() {
        let mk_law = |v: serde_json::Value| -> Law {
            let lin: LawIn = serde_json::from_value(v).unwrap();
            compact_law(lin, "20261225", true).unwrap()
        };
        let ck = Checker::new(
            vec![
                mk_law(serde_json::json!({
                    "id": "001000", "name": "가시험법", "kind": "법률",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [{"code": 10000, "text": "제10조(위임) 세부 기준은 대통령령으로 정한다.", "paras": []}]
                })),
                mk_law(serde_json::json!({
                    "id": "002000", "name": "가시험법 시행령", "kind": "대통령령",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [
                        {"code": 3000, "text": "제3조(상위기준) 기준을 정한다.", "paras": []},
                        {"code": 5000, "text": "제5조(한도)", "paras": [
                            {"no": 1, "text": "① 신청 한도는 과세표준 외 가산금까지 포함한다.", "items": []}
                        ]}
                    ]
                })),
                mk_law(serde_json::json!({
                    "id": "003000", "name": "가시험법 시행규칙", "kind": "부령",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [{"code": 4000, "text": "제4조(세부제한) 추가 서류를 요구한다.", "paras": []}]
                })),
            ],
            "20261225".to_string(),
        );
        let prec = |tag: &str, yoji: &str| -> Vec<Obj> {
            let xml = format!("<PrecService><사건번호>2025두20098</사건번호><선고일자>20250620</선고일자><판결요지>{yoji}</판결요지></PrecService>");
            prec_bytes_tracked(&ck, tag, xml.as_bytes())
                .unwrap()
                .0
                .faults
        };
        for (tag, yoji) in [
            ("vnb1_pos_myeonhal", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효임을 면할 수 없다."),
            ("vnb1_pos_reul_myeonhal", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효를 면할 수 없다."),
            ("vnb1_pos_haji_anihal", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효라고 하지 아니할 수 없다."),
            ("vnb1_pos_haji_aneul", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효라 하지 않을 수 없다."),
            ("vnb1_pos_boji_anihal", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효라고 보지 아니할 수 없다."),
            ("vnb1_pos_boji_aneul", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효라고 보지 않을 수 없다."),
            ("vnb1_pos_hyoryeok_anihal", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 효력이 없다고 하지 아니할 수 없다."),
            ("vnb1_pos_hyoryeok_myeonhal", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 효력이 없음을 면할 수 없다."),
        ] {
            let f = prec(tag, yoji);
            assert_eq!(f.len(), 1, "{tag}: {f:?}");
            assert_eq!((f[0]["law"].as_str(), f[0]["art"].as_i64()), (Some("002000"), Some(5000)), "{tag}");
        }
        for (tag, yoji) in [
            ("vnb1_neg_bol", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효라고 볼 수 없다."),
            ("vnb1_neg_hal", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효라 할 수 없다."),
            ("vnb1_neg_fused", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효라고할 수 없다."),
            ("vnb1_neg_hyo_hal", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 효력이 없다고 할 수 없다."),
            ("vnb1_neg_triple", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효임을 면할 수 없다고 볼 수 없다."),
            ("vnb1_neg_claim", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효임을 면할 수 없다고 주장하나 받아들이지 아니한다."),
        ] {
            assert!(prec(tag, yoji).is_empty(), "{tag}");
        }
        // #98 validNB(7fe7da77) 1·2: 부인/부정·아니라고 이중부정 양성/음성 대조 (INV-10)
        for (tag, yoji) in [
            (
                "vnb6_pos_buin_im",
                "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효임을 부인할 수 없다.",
            ),
            (
                "vnb6_pos_buin_rago",
                "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효라고 부인할 수 없다.",
            ),
            (
                "vnb6_pos_bujeong_im",
                "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효임을 부정할 수 없다.",
            ),
            (
                "vnb6_pos_buin_reul",
                "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효를 부인할 수 없다.",
            ),
            (
                "vnb6_pos_bujeong_ra",
                "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효라 부정할 수 없다.",
            ),
            (
                "vnb6_pos_hyo_buin",
                "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 효력이 없음을 부인할 수 없다.",
            ),
            (
                "vnb6_pos_hyo_dago_bujeong",
                "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 효력이 없다고 부정할 수 없다.",
            ),
            (
                "vnb6_pos_anirago_hal",
                "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효가 아니라고 할 수 없다.",
            ),
            (
                "vnb6_pos_anirago_bol",
                "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효가 아니라고 볼 수 없다.",
            ),
        ] {
            let f = prec(tag, yoji);
            assert_eq!(f.len(), 1, "{tag}: {f:?}");
            assert_eq!(
                (f[0]["law"].as_str(), f[0]["art"].as_i64()),
                (Some("002000"), Some(5000)),
                "{tag}"
            );
        }
        for (tag, yoji) in [
            ("vnb6_neg_buin_hal_su_itda", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효임을 부인할 수 있다."),
            ("vnb6_neg_anirago_hal_su_itda", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효가 아니라고 할 수 있다."),
            ("vnb6_neg_anirago_buin", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효가 아니라고 부인할 수 없다."),
            ("vnb6_neg_anirago_haji_aneul", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효가 아니라고 하지 않을 수 없다."),
            ("vnb6_neg_anirago_triple", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효가 아니라고 할 수 없다고 볼 수 없다."),
            ("vnb6_neg_anirago_claim", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효가 아니라고 할 수 없다고 주장하나 받아들이지 아니한다."),
            ("vnb6_neg_buin_triple", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효임을 부인할 수 없다고 볼 수 없다."),
            ("vnb6_neg_buin_claim", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효임을 부인할 수 없다고 주장하나 받아들이지 아니한다."),
            ("vnb6_neg_anida", "가시험법 시행령 제5조는 모법의 위임범위를 벗어나 무효가 아니다."),
        ] {
            assert!(prec(tag, yoji).is_empty(), "{tag}");
        }
        for (tag, frag) in [
            ("vnb2_ga_jeonghagoseo_dun", "가 정하고서 둔"),
            ("vnb2_eseo_gyujeonghagoseo_dun", "에서 규정하고서 둔"),
            ("vnb2_ga_wiimhagoseo_jeonghan", "가 위임하고서 정한"),
            ("vnb2_ga_sugwonhagoseoneun_jeonghan", "가 수권하고서는 정한"),
            ("vnb2_eseo_buyeohagoseodo_dun", "에서 부여하고서도 둔"),
            ("vnb2_robuteo_wiimdoen", "로부터 위임된"),
            ("vnb2_robuteo_wiimhago_jeonghan", "로부터 위임하고 정한"),
            (
                "vnb2_robuteo_wiimhagoseo_jeonghan",
                "로부터 위임하고서 정한",
            ),
            (
                "vnb2_robuteo_wiimhamyeonseodo_jeonghan",
                "로부터 위임하면서도 정한",
            ),
            (
                "vnb2_robuteo_wiimbadeumyeonseo_jeonghan",
                "로부터 위임받으면서 정한",
            ),
            ("vnb2_robuteo_wiimbatgo_jeonghan", "로부터 위임받고 정한"),
            ("vnb2_robuteo_wiimhayeo_jeonghan", "로부터 위임하여 정한"),
            ("vnb2_robuteo_sugwonhago_jeonghan", "로부터 수권하고 정한"),
            ("vnb2_robuteo_buyeohago_jeonghan", "로부터 부여하고 정한"),
            (
                "vnb3_robuteo_wiimbada_jeonghayeo_dun",
                "로부터 위임받아 정하여 둔",
            ),
            (
                "vnb3_eseo_wiimbada_jeonghayeo_dun",
                "에서 위임받아 정하여 둔",
            ),
            (
                "vnb3_ga_wiimhayeo_maryeonhayeo_dun",
                "가 위임하여 마련하여 둔",
            ),
            (
                "vnb3_ga_wiimbada_seoljeonghayeo_noeun",
                "가 위임받아 설정하여 놓은",
            ),
            (
                "vnb4_e_gichoreul_dumyeonseo_jeonghan",
                "에 기초를 두면서 정한",
            ),
            (
                "vnb4_e_batangeul_dumyeonseodo_jeonghan",
                "에 바탕을 두면서도 정한",
            ),
            ("vnb4_e_geungeoreul_dumyeo_jeonghan", "에 근거를 두며 정한"),
            ("vnb4_e_geungeohamyeo_jeonghan", "에 근거하며 정한"),
            ("vnb4_e_gichohamyeo_jeonghan", "에 기초하며 정한"),
            ("vnb4_ga_jeonghamyeo_dun", "가 정하며 둔"),
            ("vnb4_reul_jeonjehamyeo_jeonghan", "를 전제하며 정한"),
            ("vnb4_robuteo_wiimhamyeo_jeonghan", "로부터 위임하며 정한"),
            ("vnb5_ga_ttaro_jeonghan", "가 따로 정한"),
            ("vnb5_eseo_byeoldoro_gyujeonghan", "에서 별도로 규정한"),
            ("vnb5_ga_ttaroi_dun", "가 따로이 둔"),
            ("vnb5_eseo_byeoldo_maryeonhan", "에서 별도 마련한"),
            (
                "vnb6_eseo_gyujeonghamyeonseo_ttaroi_noeun",
                "에서 규정하면서 따로이 놓은",
            ),
            (
                "vnb6_ga_jeonghamyeonseo_ttaroi_noeun",
                "가 정하면서 따로이 놓은",
            ),
            (
                "vnb6_eseo_maryeonhamyeonseo_ttaroi_noeun",
                "에서 마련하면서 따로이 놓은",
            ),
            (
                "vnb6_eseo_gyujeonghamyeo_ttaroi_noeun",
                "에서 규정하며 따로이 놓은",
            ),
            (
                "vnb6_eseo_gyujeonghamyeonseo_ttaro_noeun",
                "에서 규정하면서 따로 놓은",
            ),
            (
                "vnb6_eseo_gyujeonghamyeonseo_byeoldoro_noeun",
                "에서 규정하면서 별도로 놓은",
            ),
            (
                "vnb6_eseo_seoljeonghamyeonseo_ttaroi_noeun",
                "에서 설정하면서 따로이 놓은",
            ),
            (
                "vnb6_ga_gyujeonghamyeo_byeoldo_noeun",
                "가 규정하며 별도 놓은",
            ),
            ("vnb6_eseo_gyujeonghamyeonseo_noeun", "에서 규정하면서 놓은"),
            ("vnb6_ga_noeun", "가 놓은"),
            ("vnb6_eseo_ttaroi_noeun", "에서 따로이 놓은"),
        ] {
            let b_yoji = format!("가시험법 시행규칙 제4조는 가시험법 시행령 제3조{frag} 기준을 넘어 모법의 위임범위를 벗어나 무효이다.");
            let bf = prec(&format!("basis_{tag}"), &b_yoji);
            assert_eq!(bf.len(), 1, "basis_{tag}: {bf:?}");
            assert_eq!(
                (bf[0]["law"].as_str(), bf[0]["art"].as_i64()),
                (Some("003000"), Some(4000)),
                "basis_{tag}"
            );
            let t_yoji =
                format!("가시험법 시행령 제5조{frag} 한도는 모법의 위임범위를 벗어나 무효이다.");
            let tf = prec(&format!("target_{tag}"), &t_yoji);
            assert_eq!(tf.len(), 1, "target_{tag}: {tf:?}");
            assert_eq!(
                (tf[0]["law"].as_str(), tf[0]["art"].as_i64()),
                (Some("002000"), Some(5000)),
                "target_{tag}"
            );
            let n_yoji = format!("가시험법 시행령 제5조{frag} 한도는 검토 대상이다.");
            assert!(
                prec(&format!("novoid_{tag}"), &n_yoji).is_empty(),
                "novoid_{tag}"
            );
        }
    }

    #[test]
    fn m2s3_prec_two_clause_double_neg_affirm_inv05_inv10() {
        let mk_law = |v: serde_json::Value| -> Law {
            let lin: LawIn = serde_json::from_value(v).unwrap();
            compact_law(lin, "20261225", true).unwrap()
        };
        let ck = Checker::new(
            vec![
                mk_law(serde_json::json!({
                    "id": "001000", "name": "가시험법", "kind": "법률",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [{"code": 10000, "text": "제10조(위임) 세부 기준은 대통령령으로 정한다.", "paras": []}]
                })),
                mk_law(serde_json::json!({
                    "id": "002000", "name": "가시험법 시행령", "kind": "대통령령",
                    "effective": "20240101", "base_date": "20240101",
                    "articles": [{
                        "code": 5000, "text": "제5조(한도)", "paras": [
                            {"no": 1, "text": "① 신청 한도는 과세표준 외 가산금까지 포함한다.", "items": []},
                            {"no": 2, "text": "② 추가 한도는 감면 대상을 제외한다.", "items": []}
                        ]
                    }]
                })),
            ],
            "20261225".to_string(),
        );
        let prec = |tag: &str, yoji: &str| -> Vec<Obj> {
            let xml = format!("<PrecService><사건번호>2025두20099</사건번호><선고일자>20250620</선고일자><판결요지>{yoji}</판결요지></PrecService>");
            prec_bytes_tracked(&ck, tag, xml.as_bytes())
                .unwrap()
                .0
                .faults
        };
        // 양성 대조 (#98 blk-2): 한 문장에 이중부정 긍정 판시가 두 절로 있는
        // 복합문장은 두 번째 절의 '무효가 아니' 때문에 문장 전체가 억제되면 안 된다.
        for (tag, yoji) in [
            (
                "two_clause_pos_hal_bol",
                "가시험법 시행령 제5조 제1항은 모법의 위임범위를 벗어나 무효가 아니라고 할 수 없다 할 것인바, 가시험법 시행령 제5조 제2항 또한 모법의 위임범위를 벗어나 무효가 아니라고 볼 수 없다.",
            ),
            (
                "two_clause_pos_bol_hal",
                "가시험법 시행령 제5조 제1항은 모법의 위임범위를 벗어나 무효가 아니라고 볼 수 없다 할 것인바, 가시험법 시행령 제5조 제2항 또한 모법의 위임범위를 벗어나 무효가 아니라고 할 수 없다.",
            ),
        ] {
            let f = prec(tag, yoji);
            let paras: Vec<i64> = f
                .iter()
                .filter(|x| x["law"] == "002000" && x["art"] == 5000)
                .map(|x| x["para"].as_i64().unwrap_or(-1))
                .collect();
            assert!(
                paras.contains(&1) && paras.contains(&2),
                "{tag}: 두 절 모두 무효 지목돼야 한다: {f:?}"
            );
            assert!(
                f.iter()
                    .all(|x| x["kind"] == "ultraViresInForce" && x["ruling"] == "위임일탈무효"),
                "{tag}: {f:?}"
            );
        }
        // 음성 대조 (INV-10): 두 번째 절이 진짜 소극 판시('무효라고 볼 수 없다')이면
        // 첫 절 이중부정에도 불구하고 문장 전체가 소극 판시로 억제돼야 한다.
        for (tag, yoji) in [
            (
                "two_clause_neg_second_passive",
                "가시험법 시행령 제5조 제1항은 모법의 위임범위를 벗어나 무효가 아니라고 할 수 없다 할 것인바, 가시험법 시행령 제5조 제2항은 모법의 위임범위를 벗어나 무효라고 볼 수 없다.",
            ),
            (
                "two_clause_neg_second_negative",
                "가시험법 시행령 제5조 제1항은 모법의 위임범위를 벗어나 무효가 아니라고 볼 수 없다 할 것인바, 가시험법 시행령 제5조 제2항은 모법의 위임범위를 벗어나 무효가 아니다.",
            ),
        ] {
            assert!(
                prec(tag, yoji).is_empty(),
                "{tag}: 소극 절이 섞인 문장은 억제돼야 한다"
            );
        }
    }
}
