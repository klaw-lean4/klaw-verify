//! `ksem/kfine.py`: 과태료 금액 읽기와 상한 대조 (`check_fines`).
//! 위치는 안에서 바이트로 다루고, 파이썬이 글자 위치를 내는 함수(`amounts`, `table_fine_hits`)만 글자로 바꿔 낸다.

use crate::frac::{dec_int, Frac};
use crate::json::J;
use crate::laws::{units, Article, Law};
use crate::pyre::{back, fwd, int_sat, nchars, rm_ws, rstrip, sl, strip, tail};
use crate::re;
use num_bigint::BigInt;
use num_traits::{Signed, Zero};
use std::collections::{HashMap, HashSet};

// #817: 조 단위를 넣는다(`1조원 이하의 과태료` 가 금액으로 잡히지 않던 자리).
// #867: 천억·백억·십억 단위를 넣는다(`1천억원` 이 조용히 사라지지 않게).
const SEG: &str = r"(?:\d[\d,]*(?:\.\d+)?\s*(?:천억|백억|십억|조|억|천만|백만|십만|만|천|백|십)?)";
fn amt() -> String {
    format!(r"{}(?:\s*{})*", SEG, SEG)
}

/// 금액 `원` 뒤 글자가 금액 꼬리(조사·단위말)인지 본다. `100만원금` 같은 낱말 내부의 `원` 을 금액으로 세지 않는다(#867).
fn won_end_ok(text: &str, end: usize) -> bool {
    let rest = &text[end..];
    let Some(c) = rest.chars().next() else {
        return true;
    };
    if !matches!(c, '가'..='힣' | 'ㄱ'..='ㅎ' | 'ㅏ'..='ㅣ') {
        return true;
    }
    for w in [
        "에서", "으로", "이나", "이면", "이고", "이든", "이다", "이지", "이상", "이하", "이내",
        "미만", "초과", "상당", "정도", "가량", "부터", "까지", "마다", "짜리", "어치", "뿐",
        "밖에", "만큼",
    ] {
        if rest.starts_with(w) {
            return true;
        }
    }
    matches!(
        c,
        '은' | '는'
            | '이'
            | '가'
            | '을'
            | '를'
            | '의'
            | '에'
            | '도'
            | '만'
            | '과'
            | '와'
            | '로'
            | '씩'
            | '당'
            | '대'
    )
}

pub fn money() -> &'static crate::pyre::LbRe {
    static R: std::sync::OnceLock<crate::pyre::LbRe> = std::sync::OnceLock::new();
    R.get_or_init(|| crate::pyre::LbRe::new(r"[\d,.]", true, &format!(r"({})\s?원", amt())))
}
re!(
    part_rx,
    r"(\d[\d,]*(?:\.\d+)?)\s*(천억|백억|십억|조|억|천만|백만|십만|만|천|백|십)?"
);
/// 과태료 상한 표지. #897: `미만`, `초과하지 아니하는`, `넘지 아니하는` 을 더한다.
const UPPER_MARK: &str =
    r"(?:이하|이내|까지|미만|(?:[을를]\s*)?(?:초과하지|넘지)\s*(?:아니하는|않는))";
re!(
    cap_rx,
    format!(r"({})\s?원\s*{}\s*의?\s*과태료", amt(), UPPER_MARK)
);
re!(
    times_rx,
    r"(\d+)\s*배\s*(?:이내|이하|에\s*상당하는|의|[을를]?\s*(?:초과하지|넘지)\s*(?:아니하는|않는|아니하고|않고|아니한|않은)?)"
);
re!(upto_rx, format!(r"({})\s?원\s*{}", amt(), UPPER_MARK));
re!(
    thresh_after,
    r"^\s*(?:이상|미만(?!\s*의?\s*과태료)|(?:[을를]\s*)?초과(?!하지\s*(?:아니하는|않는)\s*의?\s*과태료)|이하인|이내인|인\s*경우|인(?:\s|$)|까지(?!\s*의?\s*과태료))"
);
re!(
    thresh_before,
    r"(?:매출|자산|총액|금액|수입|이익|소득|자본|거래|규모|가액|보증금)[^│\n]{0,12}$"
);
re!(fixed_rx, format!(r"({})\s?원의\s*과태료", amt()));
re!(sent_split, r"(?<=다)\.\s*");
re!(border, r"[│┃|]");
re!(table_upto, r"^\s*이하(?!의\s*과태료)");
re!(paren_thresh, r"^\s*\)\s*(?:이상|미만|초과|이하)");
re!(range_start, r"원\s*(?:이상|초과)\s*$");
re!(fine_label, r"과태료(?:\s*금액)?\s*[:：]?\s*$");
re!(cont_rx, r"^(?:초과|미만|이상|이하인|인\s*경우)");
re!(blankish, r"[\s│┃|]*");
/// 칸 본문은 rstrip 했고 줄바꿈이 없으므로 `$` 는 `\z` 와 같다
pub fn cell_amt_end() -> &'static crate::pyre::LbRe {
    static R: std::sync::OnceLock<crate::pyre::LbRe> = std::sync::OnceLock::new();
    R.get_or_init(|| crate::pyre::LbRe::new(r"[\d,.]", true, &format!(r"({})\s*\z", amt())))
}
re!(
    cell_won_head,
    r"^(천억|백억|십억|조|억|천만|백만|십만|만|천|백|십)?원(?![가-힣])"
);
re!(
    table_unit_rx,
    r"단위\s*[:：]\s*(천\s*억|백\s*억|십\s*억|백\s*만|십\s*만|조|억|만|천)\s*원"
);
re!(unit_cell, r"[│┃|]\s*(\d[\d,]*(?:\.\d+)?)\s*(?=[│┃|])");
re!(
    non_amount_hdr,
    r"(?:순번|번호|연번|구분|위반횟수|횟수|건수|인원|기간|일수|개월|연도|비고|근거|법조문|위반행위|항목|등급|점수|매출|자산|규모|거래|기준액)"
);
re!(
    amount_hdr,
    r"(?:과태료|금액|백만원|십만원|만원|천원|부과|[1-9]차)"
);
re!(rule_rx, r"[─━┼┠┨├┤┌┐└┘]{3,}");
re!(
    row_mark,
    r"\s*(?:[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]|\d{1,3})(?:\.|\))\s"
);
re!(
    cited_law,
    r#"「([^」]{1,80})」\s*(?:\(\s*이하\s*[\"“][^\"”]{1,20}[\"”]\s*(?:이)?라\s?한다\s*\)\s*)?제(\d+)조(?:의(\d+))?"#
);
re!(
    cited_parent,
    r"(?<![가-힣])(?:동)?법\s*제(\d+)조(?:의(\d+))?"
);
const SUBPART: &str = r"(?:(?:\s*(?:,|[·ㆍ・]|및|또는|와|과|내지|부터|[~～∼-]))?\s*(?:제\d+항|제\d+호(?:의\d+)?|[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목)(?:\s*까지)?|\s*(?:본문|단서|전단|후단|각\s?호\s?외의\s?부분))*";
re!(
    chain_next,
    format!(
        r"{}\s*(,|[·ㆍ・]|및|또는|와|과|내지|부터)\s*제(\d+)조(?:의(\d+))?",
        SUBPART
    )
);
re!(chain_until, format!(r"{}\s*까지", SUBPART));
re!(para_lead, r"\s*제(\d+)항");
re!(
    para_range_step,
    r"\s*(?:내지|부터|[~～∼-])\s*제(\d+)항(?:\s*까지)?"
);
re!(
    para_list_step,
    r"\s*(?:,|[·ㆍ・]|및|또는|와|과)\s*제(\d+)항"
);
re!(paras_same, r"[^.。\n]{0,40}?같은\s?조\s*제(\d+)항");
re!(annex_ref, r"(?<![가-힣])별표\s*(\d+)(?:\s*의\s*(\d+))?");
re!(
    alias_def,
    r#"「([^」]{1,80})」\s*(?:\([^)]{0,30}\)\s*)?\(\s*이하\s*["“]([^"”]{1,20})["”]\s*(?:이)?라\s?한다"#
);
re!(lawname, r"「([^」]{1,80})」");
re!(art_no, r"제(\d+)조(?:의(\d+))?");
re!(crim, r"벌금|징역|금고");
// #754: 문장에 형벌 낱말이 있다고 문장 전체의 과태료 금액을 버리지 않는다. 금액에 붙은 형벌만 본다.
re!(
    crim_after,
    r"^\s*(?:이하의|이상의|이하인|의)?\s*(?:벌금|징역|금고)"
);
re!(crim_before, r"(?:벌금|징역|금고)\s*$");
re!(nonfine_title, r"포상|기금|재원|보상");
re!(nonfine_clause, r"포상금|포상|재원|기금|보상금");
re!(
    clause_end,
    r"과태료(?:(?:를|에|는|은)?\s*[,，]|와\s|\s*및\s)"
);
re!(evasion, r"징수를\s*면한");
re!(fine_and_wa_end, r"과태료\s*(?:및|와)\s*$");
re!(facility, r"공공시설");
re!(facility_misuse, r"부정(?!(?:기|형|합))");

pub const LOCAL_FACILITY: i64 = 500_000;
pub const LOCAL_ORDINANCE: i64 = 10_000_000;
pub const EVASION_TIMES: i64 = 5;

/// kfine.won
///
/// #754: 읽지 못한 글자를 건너뛰고 숫자 조각만 더하던 것을 고쳤다(`abc`=0, `1abc2`=3, `1억2억`=3억).
/// 이제 금액 꼴이 아니면 `Err` 이고, 부르는 쪽이 그 값을 버린다.
pub fn won(s: &str) -> BigInt {
    won_checked(s).unwrap_or_else(|e| panic!("읽을 수 없는 금액: {:?} ({})", s, e))
}

/// 읽을 수 있는 한국어 금액만 받는다. 단위는 조·억·천만·백만·십만·만·천·백·십 이 내림차순으로 한 번씩.
/// #817: `조` 단위를 받고, 정수가 아닌 금액(`2.5원`, `0.4원`)은 반올림해 접지 않고 오류로 돌려준다(`krw` 와 같음).
pub fn won_checked(s: &str) -> Result<BigInt, &'static str> {
    let t = crate::pyre::strip(s);
    if t.is_empty() {
        return Err("빈 금액");
    }
    let t = crate::karith::uncomma(&t.chars().filter(|c| !c.is_whitespace()).collect::<String>())
        .map_err(|_| "쉼표 위치")?;
    let chars: Vec<char> = t.chars().collect();
    let mut total = Frac::zero();
    let mut num = String::new();
    let mut last: Option<usize> = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if klaw_xml::py::decimal_value(c).is_some() || c == '.' {
            num.push(c);
            i += 1;
            continue;
        }
        // 단위: 천억·백억·십억·천만·백만·십만 은 두 글자다(#867).
        let (u, len) = match c {
            '조' => (12, 1),
            '억' => (8, 1),
            '천' | '백' | '십' => {
                let two = |p: usize| Some((p, 2));
                let next = chars.get(i + 1);
                if next == Some(&'억') {
                    two(match c {
                        '천' => 11,
                        '백' => 10,
                        _ => 9,
                    })
                    .unwrap()
                } else if next == Some(&'만') {
                    two(match c {
                        '천' => 7,
                        '백' => 6,
                        _ => 5,
                    })
                    .unwrap()
                } else {
                    (
                        match c {
                            '천' => 3,
                            '백' => 2,
                            _ => 1,
                        },
                        1,
                    )
                }
            }
            '만' => (4, 1),
            _ => return Err("읽지 못한 글자"),
        };
        if last.is_some_and(|l| u >= l) {
            return Err("단위 순서");
        }
        let k = if num.is_empty() {
            Frac::from_i64(1)
        } else {
            Frac::parse(&num).ok_or("숫자")?
        };
        total = total.add(&k.mul(&Frac::int(num_traits::pow(BigInt::from(10), u))));
        num.clear();
        last = Some(u);
        i += len;
    }
    if !num.is_empty() {
        total = total.add(&Frac::parse(&num).ok_or("숫자")?);
    }
    if total.d != BigInt::from(1) {
        return Err("정수가 아닌 금액");
    }
    Ok(total.n)
}

fn pos(v: &BigInt) -> bool {
    v.is_positive()
}

/// 금액 앞의 부호. `-100원`·`- 100원`·`△ 100원` 은 상한이 아니라 감액이므로 금액으로 세지 않는다.
/// #817: 부호와 금액 사이에 공백이 있어도 본다.
/// #867: 글머리표 `- 100만원` 과 범위 `50만원-100만원` 의 하이픈은 음수 부호가 아니다.
fn neg_before(text: &str, pos: usize) -> bool {
    let raw_before = &text[..pos];
    let before = rstrip(raw_before);
    let last = match before.chars().next_back() {
        Some(c) => c,
        None => return false,
    };
    match last {
        '−' | '－' | '△' => true,
        '-' => {
            let spaced = raw_before.len() > before.len();
            let before_dash = &before[..before.len() - 1];
            let prev = rstrip(before_dash).chars().next_back();
            let attached_prev = matches!(prev, Some(c) if c.is_alphanumeric() || c == '%' || c == ')' || c == '」' || c == ']' || c == '〕');
            if spaced {
                if attached_prev {
                    return false;
                }
                // 글머리 '-': 뒤 문맥이 감액을 말할 때만 음수 부호로 본다.
                // #871 재리뷰: 콜론·문장 경계 뒤 다른 절의 `삭제`(`- 100만원 이하: 제1호 규정을
                // 삭제한 경우`)는 금액 감액이 아니므로 경계 앞까지만 본다.
                let raw_ctx = &text[pos..fwd(text, pos, 40)];
                let ctx = match raw_ctx.find([':', '：', ';', '；', '.', '。', '\n']) {
                    Some(i) => &raw_ctx[..i],
                    None => raw_ctx,
                };
                [
                    "감액", "감소", "차감", "공제", "할인", "줄인", "줄여", "깎", "삭제",
                ]
                .iter()
                .any(|w| ctx.contains(w))
            } else {
                !attached_prev
            }
        }
        _ => false,
    }
}

/// 금액 글(`원` 앞부분). 전체가 읽히지 않으면 공백으로 갈라진 조각 가운데 뒤에서 첫 유효 금액을 쓴다(#817).
/// 한 일치가 `1억2억 3만원` 처럼 뒤의 정상 금액을 삼키지 않게 한다.
fn amt_value(g1: &str, text: &str, g1_start: usize) -> Option<BigInt> {
    if neg_before(text, g1_start) {
        return None;
    }
    if let Ok(v) = won_checked(g1) {
        if pos(&v) {
            return Some(v);
        }
    }
    let is_sp = |c: char| klaw_xml::py::is_space(c);
    let mut best: Option<BigInt> = None;
    let mut p = 0usize;
    while p < g1.len() {
        let ch = g1[p..].chars().next().unwrap();
        if is_sp(ch) {
            p += ch.len_utf8();
            continue;
        }
        let st = p;
        while p < g1.len() {
            let c = g1[p..].chars().next().unwrap();
            if is_sp(c) {
                break;
            }
            p += c.len_utf8();
        }
        if neg_before(text, g1_start + st) {
            continue;
        }
        if let Ok(v) = won_checked(&g1[st..p]) {
            if pos(&v) {
                best = Some(v);
            }
        }
    }
    best
}

fn amount_of(m: &crate::pyre::Caps, text: &str) -> Option<BigInt> {
    amt_value(m.gs(1), text, m.s(1))
}

/// `money()` 일치를 흘어 읽히는 금액만 (값, 시작 바이트, 끝 바이트) 로 낸다.
/// #817: 한 일치 전체가 읽히지 않으면(`1억2억 3만원`) 공백으로 갈라진 조각을 따로 읽어,
/// 깨진 금액이 뒤의 정상 금액을 삼키지 않게 한다.
fn money_hits(text: &str) -> Vec<(BigInt, usize, usize)> {
    // 금액 꼴은 끝에 `원` 이 있어야 맞는다. `원` 이 없으면 긴 입력에서도 일찍 비운다 (#910).
    if !text.contains('원') {
        return Vec::new();
    }
    let is_sp = |c: char| klaw_xml::py::is_space(c);
    let mut out = Vec::new();
    for m in money().finditer(text) {
        if !won_end_ok(text, m.end()) {
            continue;
        }
        let g1 = m.gs(1);
        let g1s = m.s(1);
        if !neg_before(text, m.start()) {
            if let Ok(v) = won_checked(g1) {
                if pos(&v) {
                    out.push((v, m.start(), m.end()));
                    continue;
                }
            }
        }
        let mut p = 0usize;
        while p < g1.len() {
            let ch = g1[p..].chars().next().unwrap();
            if is_sp(ch) {
                p += ch.len_utf8();
                continue;
            }
            let st = p;
            while p < g1.len() {
                let c = g1[p..].chars().next().unwrap();
                if is_sp(c) {
                    break;
                }
                p += c.len_utf8();
            }
            let cs = g1s + st;
            if neg_before(text, cs) {
                continue;
            }
            if let Ok(v) = won_checked(&g1[st..p]) {
                if pos(&v) {
                    let mut ce = g1s + p;
                    // 바로 뒤의 `원`(또는 공백+`원`)까지 금액의 끝으로 본다.
                    let rest = &text[ce..];
                    let ws: usize = rest
                        .chars()
                        .take_while(|&c| is_sp(c))
                        .map(|c| c.len_utf8())
                        .sum();
                    if rest[ws..].starts_with('원') {
                        ce += ws + '원'.len_utf8();
                    }
                    out.push((v, cs, ce));
                }
            }
        }
    }
    out
}

/// kfine.amounts: [(금액, 시작, 끝)] 위치는 글자
pub fn amounts(text: &str) -> Vec<(BigInt, usize, usize)> {
    money_hits(text)
        .into_iter()
        .map(|(v, s, e)| {
            (
                v,
                crate::pyre::char_idx(text, s),
                crate::pyre::char_idx(text, e),
            )
        })
        .collect()
}

pub fn law_caps(text: &str) -> Vec<BigInt> {
    // #754: `0원 이하의 과태료` 의 0 은 상한이 아니다(0 상한은 모든 부과액을 위반으로 만든다).
    cap_rx()
        .finditer(text)
        .iter()
        .filter_map(|m| amount_of(&m, text))
        .collect()
}

/// 상한 문구의 앞뒤가 기준 금액·범위가 아닌지 본다(#867).
fn cap_context_ok(sent: &str, m: &crate::pyre::Caps) -> bool {
    let before = &sent[back(sent, m.start(), 20)..m.start()];
    if thresh_before().is_search(before) {
        return false;
    }
    let g1_end = m.e(1);
    let rest = &sent[g1_end..];
    let ws: usize = rest
        .chars()
        .take_while(|c| klaw_xml::py::is_space(*c))
        .map(|c| c.len_utf8())
        .sum();
    let after_start = if rest[ws..].starts_with('원') {
        g1_end + ws + '원'.len_utf8()
    } else {
        m.end()
    };
    let after = &sent[after_start..fwd(sent, after_start, 24)];
    !thresh_after().is_match(after)
}

pub fn fine_caps(article_text: &str) -> Vec<BigInt> {
    let mut caps = Vec::new();
    for sent in sent_split().split(article_text) {
        if sent.contains("과태료") {
            for m in upto_rx().finditer(sent) {
                if let Some(v) = amount_of(&m, sent) {
                    if cap_context_ok(sent, &m) {
                        caps.push(v);
                    }
                }
            }
            for m in fixed_rx().finditer(sent) {
                if let Some(v) = amount_of(&m, sent) {
                    if cap_context_ok(sent, &m) {
                        caps.push(v);
                    }
                }
            }
        }
    }
    caps
}

// ------------------------------------------------------------ 표

fn cell_text(line: &str, k: usize) -> String {
    let parts = border().split(line);
    if k < parts.len() {
        strip(parts[k]).to_string()
    } else {
        String::new()
    }
}

fn next_cell(lines: &[&str], i: usize, k: usize) -> String {
    for ln in lines.iter().skip(i + 1) {
        if !blankish().is_full(ln) {
            return if border().is_search(ln) {
                cell_text(ln, k)
            } else {
                String::new()
            };
        }
    }
    String::new()
}

fn prev_cell(lines: &[&str], i: usize, k: usize) -> String {
    for j in (0..i).rev() {
        let ln = lines[j];
        if !blankish().is_full(ln) {
            return if border().is_search(ln) {
                cell_text(ln, k)
            } else {
                String::new()
            };
        }
    }
    String::new()
}

/// 표를 줄로 나눈 것과 각 줄의 시작 바이트
pub struct Lines<'t> {
    pub lines: Vec<&'t str>,
    pub starts: Vec<usize>,
}

impl<'t> Lines<'t> {
    pub fn new(t: &'t str) -> Lines<'t> {
        let lines: Vec<&str> = t.split('\n').collect();
        let mut starts = Vec::with_capacity(lines.len());
        let mut p = 0;
        for l in &lines {
            starts.push(p);
            p += l.len() + 1;
        }
        Lines { lines, starts }
    }
    /// table.count("\n", 0, pos)
    pub fn line_of(&self, pos: usize) -> usize {
        self.starts.partition_point(|&s| s <= pos) - 1
    }
}

/// kfine.table_context (start, end 는 바이트)
pub fn table_context(table: &str, start: usize, end: usize, tl: &Lines) -> (String, String) {
    let ls = table[..start].rfind('\n').map(|x| x + 1).unwrap_or(0);
    let le = table[end..]
        .find('\n')
        .map(|x| x + end)
        .unwrap_or(table.len());
    let k = border().count(&table[ls..start]);
    if k == 0 && !border().is_search(sl(table, end, le)) {
        return (
            table[back(table, start, 20)..start].to_string(),
            table[end..fwd(table, end, 24)].to_string(),
        );
    }
    let bsplit = border().split(&table[ls..start]);
    let mut before = bsplit.last().unwrap().to_string();
    let seg = sl(table, end, le);
    let first = match border().search(seg) {
        Some(m) => &seg[..m.start()],
        None => seg,
    };
    let mut after = strip(first).to_string();
    let i = tl.line_of(start);
    if nchars(&after) <= 1 {
        let nxt = next_cell(&tl.lines, i, k);
        let joined = format!("{}{}", after, nxt);
        if cont_rx().is_match(&joined) {
            after = joined;
        }
    }
    if strip(&before).is_empty() && k > 0 {
        let prev = prev_cell(&tl.lines, i, k);
        if range_start().is_search(&prev) {
            before = format!("{} ", prev);
        } else if after == "이하" {
            before = "\0".to_string();
        }
    }
    (before, after)
}

fn split_won_hits(table: &str, tl: &Lines) -> Vec<(BigInt, usize)> {
    let mut out = Vec::new();
    for (i, ln) in tl.lines.iter().enumerate() {
        let mut starts = vec![0usize];
        starts.extend(border().spans(ln).into_iter().map(|(_, e)| e));
        for (k, cell) in border().split(ln).into_iter().enumerate() {
            if k == 0 || cell.contains('원') {
                continue;
            }
            let rc = rstrip(cell);
            let m = match cell_amt_end().search(rc) {
                Some(m) => m,
                None => continue,
            };
            let nxt = next_cell(&tl.lines, i, k);
            let h = match cell_won_head().match_at(&nxt, 0) {
                Some(h) => h,
                None => continue,
            };
            let before = &cell[..m.start()];
            let after = strip(&nxt[h.end()..]);
            if thresh_after().is_match(after)
                || paren_thresh().is_match(after)
                || thresh_before().is_search(tail(before, 20))
                || (table_upto().is_match(after) && !fine_label().is_search(before))
            {
                continue;
            }
            let v = match won_checked(&format!("{}{}", m.gs(1), h.gs(1))) {
                Ok(v) if pos(&v) => v,
                _ => continue,
            };
            out.push((v, tl.starts[i] + starts[k] + m.s(1)));
        }
    }
    let _ = table;
    out
}

fn is_non_amount_col(tl: &Lines, line_idx: usize, col_idx: usize) -> bool {
    if col_idx == 0 {
        return true;
    }
    // 표 상단 경계 탐색
    let mut top = line_idx;
    while top > 0
        && (border().is_search(tl.lines[top - 1]) || rule_rx().is_search(tl.lines[top - 1]))
    {
        top -= 1;
    }
    // 표 첫 데이터 행 이전의 헤더 행들에서 col_idx 열 헤더 텍스트 수집
    let mut hdr = String::new();
    let mut saw_bordered = false;
    for j in top..line_idx {
        let ln = tl.lines[j];
        if rule_rx().is_search(ln) {
            if saw_bordered {
                break;
            }
            continue;
        }
        if border().is_search(ln) {
            saw_bordered = true;
            let c = cell_text(ln, col_idx);
            if !c.is_empty() {
                if !hdr.is_empty() {
                    hdr.push(' ');
                }
                hdr.push_str(&c);
            }
        }
    }
    if !hdr.is_empty() {
        // #817: 헤더가 열의 성격을 정하면 첫 열 휴리스틱보다 헤더를 먼저 믿는다.
        // (헤더가 `과태료` 인 첫 금액 열이 다음 열의 한글 때문에 순번 열로 빠지지 않게.)
        if non_amount_hdr().is_search(&hdr) {
            return !amount_hdr().is_search(&hdr);
        }
        if amount_hdr().is_search(&hdr) {
            return false;
        }
    }
    // 헤더가 없거나 병합된 경우라도 좌측 외곽선 바로 뒤 첫 열(col_idx == 1)이고 다음 열이 한글 설명이면 순번 열로 간주
    let cur = tl.lines[line_idx];
    if col_idx == 1 && cell_text(cur, 0).is_empty() {
        let next_col = cell_text(cur, 2);
        if next_col.chars().any(|c| ('가'..='힣').contains(&c)) {
            return true;
        }
    }
    false
}

/// 단위 선언이 걸리는 표 블록의 끝 줄(제외).
/// 선언과 표 사이의 빈 줄은 건너뛰고, 표가 시작된 뒤 빈 줄·보통 글줄·본문 끝에서 끊는다(#867).
fn table_block_end(tl: &Lines, decl_line: usize) -> usize {
    let mut j = decl_line + 1;
    let mut seen = false;
    while j < tl.lines.len() {
        let ln = tl.lines[j];
        if strip(ln).is_empty() {
            if seen {
                break;
            }
            j += 1;
            continue;
        }
        if !border().is_search(ln) && !rule_rx().is_search(ln) {
            break;
        }
        seen = true;
        j += 1;
    }
    j
}

fn table_unit_mult(u: &str) -> i64 {
    let clean: String = u.chars().filter(|c| !c.is_whitespace()).collect();
    match clean.as_str() {
        "천억" => 100_000_000_000,
        "백억" => 10_000_000_000,
        "십억" => 1_000_000_000,
        "백만" => 1_000_000,
        "십만" => 100_000,
        "조" => 1_000_000_000_000,
        "억" => 100_000_000,
        "만" => 10_000,
        "천" => 1_000,
        _ => 0,
    }
}

/// kfine.table_fine_hits: (금액, 바이트 위치)
pub fn table_fine_hits_b(table: &str, tl: &Lines) -> Vec<(BigInt, usize)> {
    let mut out = Vec::new();
    for (v, ms, me) in money_hits(table) {
        let (before, after) = table_context(table, ms, me, tl);
        if thresh_after().is_match(&after)
            || paren_thresh().is_match(&after)
            || thresh_before().is_search(tail(&before, 20))
            || (table_upto().is_match(&after)
                && !range_start().is_search(&before)
                && before != "\0"
                && !fine_label().is_search(&before))
        {
            continue;
        }
        out.push((v, ms));
    }
    out.extend(split_won_hits(table, tl));
    // #754: 단위 선언은 그 선언 뒤, 같은 표 블록 안의 금액에만 붙는다.
    // 예전에는 금액보다 뒤에 선 선언도 소급했고(`or_else(first)`), 선언 없는 다음 표에도 이어졌다.
    let unit_spans: Vec<(usize, usize, i64)> = table_unit_rx()
        .finditer(table)
        .into_iter()
        .map(|um| {
            (
                um.start(),
                tl.line_of(um.start()),
                table_unit_mult(um.gs(1)),
            )
        })
        .filter(|&(_, _, mul)| mul > 0)
        .collect();
    if !unit_spans.is_empty() {
        for m in unit_cell().finditer(table) {
            let (ms, me) = (m.s(1), m.e(1));
            let line = tl.line_of(ms);
            let unit_mul = unit_spans
                .iter()
                .rev()
                .find(|&&(pos, decl_line, _)| pos <= ms && line < table_block_end(tl, decl_line))
                .map(|&(_, _, mul)| mul)
                .unwrap_or(0);
            if unit_mul <= 0 {
                continue;
            }
            let (before, after) = table_context(table, ms, me, tl);
            if thresh_after().is_match(&after)
                || paren_thresh().is_match(&after)
                || thresh_before().is_search(tail(&before, 20))
                || (table_upto().is_match(&after)
                    && !range_start().is_search(&before)
                    && before != "\0"
                    && !fine_label().is_search(&before))
            {
                continue;
            }
            let line_idx = tl.line_of(ms);
            let col_idx = border().count(&table[tl.starts[line_idx]..ms]);
            if is_non_amount_col(tl, line_idx, col_idx) {
                continue;
            }
            // #817: 쉼표 묶음을 검사한다(`1,2,3` 칸을 123 으로 읽지 않게).
            let d = match crate::karith::uncomma(m.gs(1)) {
                Ok(d) => d,
                Err(_) => continue,
            };
            if let Some(f) = Frac::parse(&d) {
                let v = f.mul(&Frac::from_i64(unit_mul)).round();
                if pos(&v) {
                    out.push((v, ms));
                }
            }
        }
    }
    // #817: 명시 금액·줄바뀐 금액·단위 칸 금액을 이어 붙인 순서가 아니라 문서 순서로 낸다.
    out.sort_by_key(|x| x.1);
    out
}

/// 글자 위치로
pub fn table_fine_hits(table: &str) -> Vec<(BigInt, usize)> {
    let tl = Lines::new(table);
    table_fine_hits_b(table, &tl)
        .into_iter()
        .map(|(v, p)| (v, crate::pyre::char_idx(table, p)))
        .collect()
}

pub fn table_fines(table: &str) -> Vec<BigInt> {
    let tl = Lines::new(table);
    table_fine_hits_b(table, &tl)
        .into_iter()
        .map(|(v, _)| v)
        .collect()
}

fn is_sep(ln: &str) -> bool {
    rule_rx().is_search(ln) || (border().is_search(ln) && strip(&border().sub(ln, "")).is_empty())
}
fn joinable(ln: &str) -> bool {
    !is_sep(ln) && (border().is_search(ln) || strip(ln).is_empty())
}
fn row_starts(ln: &str) -> bool {
    let cells: Vec<&str> = border()
        .split(ln)
        .into_iter()
        .map(strip)
        .filter(|c| !c.is_empty())
        .collect();
    if cells.is_empty() {
        return false;
    }
    if row_mark().is_match(&format!(" {} ", cells[0])) {
        return true;
    }
    cells.len() >= 3
        && (1..=3).contains(&cells[0].len())
        && cells[0].chars().all(|c| c.is_ascii_digit())
        && cells[1].chars().any(|c| ('가'..='힣').contains(&c))
}

/// kfine.row_span (pos 는 바이트)
pub fn row_span(tl: &Lines, pos: usize) -> (usize, usize) {
    let lines = &tl.lines;
    let i = tl.line_of(pos);
    if !border().is_search(lines[i]) {
        return (i, i);
    }
    let mut lo = i;
    while lo > 0 && !row_starts(lines[lo]) && joinable(lines[lo - 1]) {
        lo -= 1;
    }
    let mut hi = i;
    while hi + 1 < lines.len() && joinable(lines[hi + 1]) && !row_starts(lines[hi + 1]) {
        hi += 1;
    }
    (lo, hi)
}

/// kfine.row_text (pos 는 바이트)
pub fn row_text(tl: &Lines, pos: usize) -> String {
    let (lo, hi) = row_span(tl, pos);
    if lo == hi && !border().is_search(tl.lines[lo]) {
        return tl.lines[lo].to_string();
    }
    let mut cells: Vec<String> = Vec::new();
    for ln in &tl.lines[lo..=hi] {
        if strip(ln).is_empty() {
            continue;
        }
        for (k, c) in border().split(ln).into_iter().enumerate() {
            if cells.len() <= k {
                cells.resize(k + 1, String::new());
            }
            // #897: 여러 줄에 걸친 칸은 줄 사이를 공백으로 이어 붙인다.
            let part = strip(c);
            if !part.is_empty() {
                if !cells[k].is_empty() {
                    cells[k].push(' ');
                }
                cells[k].push_str(part);
            }
        }
    }
    cells.join(" │ ")
}

/// kfine.label
pub fn label(w: &BigInt) -> String {
    let e8 = BigInt::from(100_000_000);
    let e4 = BigInt::from(10_000);
    use num_integer::Integer;
    // #817: 0 을 `0억원` 이 아니라 `0원` 으로, 억 단위에도 세 자리 쉼표를 붙인다(`12,345억원`).
    if w.is_zero() {
        return "0원".to_string();
    }
    if w.mod_floor(&e8).is_zero() {
        return format!("{}억원", commas(&w.div_floor(&e8)));
    }
    if w.mod_floor(&e4).is_zero() {
        return format!("{}만원", commas(&w.div_floor(&e4)));
    }
    format!("{}원", commas(w))
}

/// 파이썬 `f"{n:,}"`
pub fn commas(n: &BigInt) -> String {
    let s = n.abs().to_string();
    let b = s.as_bytes();
    let mut out = String::new();
    for (i, c) in b.iter().enumerate() {
        if i > 0 && (b.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(*c as char);
    }
    if n.is_negative() {
        format!("-{}", out)
    } else {
        out
    }
}

// ------------------------------------------------------------ 인용

pub type Paras = Option<Vec<i64>>; // frozenset: 정렬·중복 제거한 목록

/// kfine._paras_at (pos 는 바이트)
pub fn paras_at(text: &str, p: usize) -> Paras {
    paras_at_ex(text, p).0
}

/// `paras_at` 과 같되, 항 표기는 있었으나 범위를 전개하지 못한 경우를 따로 표시한다.
/// 두 번째 값이 `true` 면 “항 지정 없음”이 아니라 “지정은 있었지만 해석 실패”다.
/// 해석 실패를 지정 없음으로 접으면 조 전체 상한을 쓰면서 `para_fallback` 이 false 로 남는다 (#617).
pub fn paras_at_ex(text: &str, p: usize) -> (Paras, bool) {
    let Some(m) = para_lead().match_at(text, p) else {
        return (None, false);
    };
    let mut v = Vec::new();
    // #817: 숫자가 아닌 글자·i64 밖 번호는 지정 실패로 표시한다(포화해 다른 번호와 섞이지 않게).
    let Some(mut last) = int_sat(m.gs(1)) else {
        return (None, true);
    };
    // #754: `제0항` 은 항 지정이 아니다.
    if last <= 0 {
        return (None, true);
    }
    v.push(last);
    let mut cur = m.end();
    loop {
        if let Some(rm) = para_range_step().match_at(text, cur) {
            let Some(hi) = int_sat(rm.gs(1)) else {
                return (None, true);
            };
            if hi < last || hi - last > 200 {
                return (None, true);
            }
            for k in (last + 1)..=hi {
                v.push(k);
            }
            last = hi;
            cur = rm.end();
            continue;
        }
        if let Some(lm) = para_list_step().match_at(text, cur) {
            let Some(x) = int_sat(lm.gs(1)) else {
                return (None, true);
            };
            last = x;
            if last <= 0 {
                return (None, true);
            }
            v.push(last);
            cur = lm.end();
            continue;
        }
        break;
    }
    if let Some(sm) = paras_same().match_at(text, cur) {
        let Some(mut sp) = int_sat(sm.gs(1)) else {
            return (None, true);
        };
        if sp <= 0 {
            return (None, true);
        }
        v.push(sp);
        let mut scur = sm.end();
        loop {
            if let Some(rm) = para_range_step().match_at(text, scur) {
                let Some(hi) = int_sat(rm.gs(1)) else {
                    return (None, true);
                };
                if hi < sp || hi - sp > 200 {
                    return (None, true);
                }
                for k in (sp + 1)..=hi {
                    v.push(k);
                }
                sp = hi;
                scur = rm.end();
                continue;
            }
            if let Some(lm) = para_list_step().match_at(text, scur) {
                let Some(x) = int_sat(lm.gs(1)) else {
                    return (None, true);
                };
                sp = x;
                if sp <= 0 {
                    return (None, true);
                }
                v.push(sp);
                scur = lm.end();
                continue;
            }
            break;
        }
    }
    v.sort();
    v.dedup();
    (Some(v), false)
}

fn code_of(a: &str, b: Option<&str>) -> i64 {
    use crate::laws::{encode_branch, INVALID_CODE};
    // #817: 읽지 못한 번호·표현할 수 없는 갈래는 기본 위치가 아니라 INVALID_CODE 다.
    let Some(an) = int_sat(a) else {
        return INVALID_CODE;
    };
    let bn = match b {
        None => 0,
        Some(x) => match int_sat(x) {
            Some(v) => v,
            None => return INVALID_CODE,
        },
    };
    encode_branch(an, bn)
}

fn chain_cites_at(
    text: &str,
    first_code: i64,
    after_art: usize,
    codes: &[i64],
) -> Vec<(i64, Paras, bool)> {
    let mut out = Vec::new();
    let mut cur = first_code;
    let (p0, bad0) = paras_at_ex(text, after_art);
    out.push((cur, p0, bad0));
    let mut p = after_art;
    while let Some(n) = chain_next().match_at(text, p) {
        let nxt = code_of(n.gs(2), n.g(3));
        let mut end = n.end();
        let conj = n.gs(1);
        if conj == "부터" || conj == "내지" {
            let mut end_paras: Paras = None;
            let mut end_bad = false;
            if conj == "부터" {
                if let Some(u) = chain_until().match_at(text, n.end()) {
                    end = u.end();
                    // #897: `…부터 제12조제2항까지` 의 끝 항을 소비만 하고 버리지 않는다.
                    // 항이 없으면(`…까지`) paras_at_ex 가 (None, false) 다.
                    let (pp, bb) = paras_at_ex(text, n.end());
                    end_paras = pp;
                    end_bad = bb;
                }
            }
            // #754: 역방향 범위(`제12조부터 제10조까지`)는 끝 조만 조용히 넣지 않고 표시한다.
            // #817: 표현할 수 없는 위치가 낀 범위도 펼치지 않고 표시한다.
            if nxt <= cur || cur < 0 || nxt < 0 {
                if let Some(last) = out.last_mut() {
                    last.2 = true;
                }
                p = end;
                continue;
            }
            out.extend(
                codes
                    .iter()
                    .filter(|&&c| cur < c && c < nxt)
                    .map(|&c| (c, None, false)),
            );
            out.push((nxt, end_paras, end_bad));
            cur = nxt;
            p = end;
            continue;
        }
        let (pn, badn) = paras_at_ex(text, n.end());
        out.push((nxt, pn, badn));
        cur = nxt;
        p = end;
    }
    out
}

/// kfine.parent_cites(text, codes, with_paras=True)
pub fn parent_cites(text: &str, codes: &[i64]) -> Vec<(i64, Paras)> {
    parent_cites_ex(text, codes)
        .into_iter()
        .map(|(c, p, _)| (c, p))
        .collect()
}

/// `parent_cites` 와 같되, 항 범위 해석 실패 표시를 함께 낸다.
pub fn parent_cites_ex(text: &str, codes: &[i64]) -> Vec<(i64, Paras, bool)> {
    let mut out = Vec::new();
    for m in cited_parent().finditer(text) {
        out.extend(chain_cites_at(
            text,
            code_of(m.gs(1), m.g(2)),
            m.end(),
            codes,
        ));
    }
    out
}

pub fn parent_codes(text: &str, codes: &[i64]) -> Vec<i64> {
    parent_cites(text, codes).into_iter().map(|x| x.0).collect()
}

// ------------------------------------------------------------ 문장

pub fn sentence_fines(text: &str) -> Vec<BigInt> {
    let mut out = Vec::new();
    for sent in sent_split().split(text) {
        if !sent.contains("과태료") {
            continue;
        }
        for (v, ms, me) in money_hits(sent) {
            let after = &sent[me..fwd(sent, me, 24)];
            let before = &sent[back(sent, ms, 20)..ms];
            if thresh_after().is_match(after)
                || thresh_before().is_search(before)
                || crim_after().is_match(after)
                || crim_before().is_search(before)
            {
                continue;
            }
            out.push(v);
        }
    }
    out
}

pub fn fine_clauses(sent: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut p = 0;
    for (_, e) in clause_end().spans(sent) {
        out.push(&sent[p..e]);
        p = e;
    }
    out.push(&sent[p..]);
    out.into_iter().filter(|c| !strip(c).is_empty()).collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Ordinance,
    Facility,
    Evasion,
}
impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Ordinance => "ordinance",
            Kind::Facility => "facility",
            Kind::Evasion => "evasion",
        }
    }
}

fn local_fine_clause(cl: &str, out: &mut Vec<(BigInt, Kind)>) {
    if !cl.contains("과태료") || nonfine_clause().is_search(cl) {
        return;
    }
    if evasion().is_search(cl) {
        if let Some(t) = times_rx().search(cl) {
            out.push((dec_int(t.gs(1)), Kind::Evasion));
            return;
        }
    }
    let kind = if facility().is_search(cl) && facility_misuse().is_search(cl) {
        Kind::Facility
    } else {
        Kind::Ordinance
    };
    for (v, ms, me) in money_hits(cl) {
        let after = &cl[me..fwd(cl, me, 24)];
        let before = &cl[back(cl, ms, 20)..ms];
        if thresh_after().is_match(after)
            || thresh_before().is_search(before)
            || crim_after().is_match(after)
            || crim_before().is_search(before)
        {
            continue;
        }
        out.push((v, kind));
    }
}

pub fn local_fines(text: &str, title: &str) -> Vec<(BigInt, Kind)> {
    if nonfine_title().is_search(title) {
        return vec![];
    }
    let mut out = Vec::new();
    for sent in sent_split().split(text) {
        if !sent.contains("과태료") {
            continue;
        }
        let cls = fine_clauses(sent);
        let mut idx = 0usize;
        while idx < cls.len() {
            let mut cur = cls[idx].to_string();
            // #867: `과태료 및 수수료는 …` 처럼 앞 조각에 금액이 없고 `과태료 및/와` 로 이어진
            // 조각은 나눠서 버리지 않고 다음 조각과 합져 읽는다.
            while idx + 1 < cls.len()
                && fine_and_wa_end().is_search(&cur)
                && money_hits(&cur).is_empty()
            {
                idx += 1;
                cur.push_str(cls[idx]);
            }
            local_fine_clause(&cur, &mut out);
            idx += 1;
        }
    }
    out
}

/// `fine_text.all` 에서 현행이 아닌 항의 본문을 빼낸다 (#33).
fn fine_all_filtered(all: &str, paras: &[(i64, String)], excluded: &[i64]) -> String {
    if excluded.is_empty() {
        return all.to_string();
    }
    let mut s = all.to_string();
    for (no, t) in paras {
        if excluded.contains(no) {
            if t.is_empty() {
                return String::new();
            }
            if let Some(p) = s.find(t.as_str()) {
                s.replace_range(p..p + t.len(), "");
            } else {
                // 합쳐진 본문에서 제외 항을 찾지 못하면 비현행 금액을 분리할 수 없다 (#33).
                return String::new();
            }
        }
    }
    s
}

fn fine_para_excluded(law: &Law, a: &Article, no: i64) -> bool {
    if a.deleted_paras.contains(&no) || law.expired_at(a.code, no, 0) {
        return true;
    }
    if a.paras.iter().any(|p| p.no == no && !law.para_live(a, p)) {
        return true;
    }
    // 호·목 본문이 있으면 현행 트리만 쓰고, 빈 문맥 골격에 비현행 자식이 있으면
    // 합쳐진 fine_text 의 구성을 알 수 없으므로 항 전체를 버린다 (#33).
    let has_non_live_child = a.non_live_fine_paras.contains(&no)
        || law.expired.iter().any(|&(art, para, item, passed)| {
            art == a.code
                && (para == 0 || para == no)
                && item != 0
                && passed
                && law.expired_at(art, no, item)
        });
    a.paras.iter().filter(|p| p.no == no).any(|p| {
        let has_bodies = p
            .items
            .iter()
            .any(|it| !it.text.is_empty() || it.subs.iter().any(|s| !s.text.is_empty()));
        let non_live = p.items.iter().any(|it| {
            !law.item_live(a, p, it) || it.subs.iter().any(|s| !law.sub_live(a, p, it, s))
        });
        has_bodies || non_live
    }) || has_non_live_child
}

fn article_text(law: &Law, a: &Article) -> String {
    let txt = a.text.as_deref().unwrap_or("");
    let mut parts: Vec<String> = Vec::new();
    if !txt.is_empty() {
        parts.push(txt.to_string());
    }
    for p in &a.paras {
        if !law.para_live(a, p) {
            continue;
        }
        parts.push(p.text.clone());
        for it in &p.items {
            if !law.item_live(a, p, it) {
                continue;
            }
            parts.push(it.text.clone());
            // 현행 목만 상한으로 수집한다 (#33).
            parts.extend(
                it.subs
                    .iter()
                    .filter(|s| law.sub_live(a, p, it, s))
                    .map(|s| s.text.clone()),
            );
        }
    }
    // 본문과 `fine_text` 를 함께 쓰되 현행이 아닌 항은 뺀다 (#33).
    if let Some((all, ps)) = &a.fine_text {
        let excluded: Vec<i64> = ps
            .iter()
            .filter_map(|(no, _)| fine_para_excluded(law, a, *no).then_some(*no))
            .collect();
        parts.push(fine_all_filtered(all, ps, &excluded));
    }
    parts.join(" ")
}

fn paras_text(law: &Law, a: &Article, paras: &[i64]) -> String {
    let txt = a.text.as_deref().unwrap_or("");
    let mut parts: Vec<String> = Vec::new();
    if !txt.is_empty() {
        parts.push(txt.to_string());
    }
    for p in &a.paras {
        // 현행 항·호·목의 본문만 상한으로 수집한다 (#33).
        if !law.para_live(a, p) || !paras.contains(&p.no) {
            continue;
        }
        parts.push(p.text.clone());
        for it in &p.items {
            if !law.item_live(a, p, it) {
                continue;
            }
            parts.push(it.text.clone());
            parts.extend(
                it.subs
                    .iter()
                    .filter(|s| law.sub_live(a, p, it, s))
                    .map(|s| s.text.clone()),
            );
        }
    }
    // 본문이 비어 있어도 `fine_text.paras` 에서 현행이 아닌 항은 건너뛴다 (#33).
    if let Some((_, ps)) = &a.fine_text {
        for (no, t) in ps {
            if paras.contains(no) && !fine_para_excluded(law, a, *no) {
                parts.push(t.clone());
            }
        }
    }
    parts.join(" ")
}

// ------------------------------------------------------------ check_fines

pub struct Ctx<'a> {
    pub laws: &'a [Law],
    pub byname: HashMap<String, usize>,
    pub levels: Vec<i64>,
}

impl<'a> Ctx<'a> {
    pub fn new(laws: &'a [Law]) -> Ctx<'a> {
        let mut byname: HashMap<String, usize> = HashMap::new();
        for (i, l) in laws.iter().enumerate() {
            let k = rm_ws(&l.name);
            let keep_existing = byname
                .get(&k)
                .is_some_and(|&prev| !laws[prev].context && l.context);
            if !keep_existing {
                byname.insert(k, i);
            }
        }
        let levels = laws.iter().map(|l| l.hierarchy_level()).collect();
        Ctx {
            laws,
            byname,
            levels,
        }
    }
}

/// 본문에서 별표를 인용한 단위 하나와 그 단위가 대는 상한들(#754).
#[derive(Clone)]
struct AnnexCite {
    caps: Vec<BigInt>,
    art: i64,
    text: String,
    dup: bool,
}

/// 법령마다의 기억(파이썬 `arts`): 결과가 순수 함수라 스레드마다 따로 둔다
#[derive(Default)]
pub struct Memo {
    arts: HashMap<(usize, i64, Paras, bool), (Vec<BigInt>, bool, bool)>,
    fa: HashMap<usize, std::sync::Arc<Vec<(i64, Vec<BigInt>, HashSet<i64>)>>>,
}

struct W<'c, 'a> {
    c: &'c Ctx<'a>,
    m: &'c mut Memo,
}

impl<'c, 'a> W<'c, 'a> {
    fn law(&self, i: usize) -> &'a Law {
        &self.c.laws[i]
    }
    /// art_caps: (상한들, 항에서 조 전체로 돌아갔는가)
    fn art_caps(&mut self, li: usize, code: i64, paras: &Paras) -> Vec<BigInt> {
        self.art_caps_f(li, code, paras, false).0
    }
    /// 두 번째 값은 “항 지정을 지키지 못하고 조 전체 상한으로 떨어졌다”는 표시이고,
    /// 세 번째 값은 “인용 대상 조·항 번호가 법령 안에서 중복된다”는 표시다(#817).
    fn art_caps_f(
        &mut self,
        li: usize,
        code: i64,
        paras: &Paras,
        malformed: bool,
    ) -> (Vec<BigInt>, bool, bool) {
        let key = (li, code, paras.clone(), malformed);
        if let Some(v) = self.m.arts.get(&key) {
            return v.clone();
        }
        let law = self.law(li);
        let mut got = Vec::new();
        let mut live_arts = 0usize;
        let mut live_para_hits = 0usize;
        for a in &law.articles {
            if a.code == code && law.art_live(a) {
                live_arts += 1;
                if let Some(ps) = paras {
                    for &pno in ps {
                        if a.paras.iter().filter(|p| p.no == pno && !p.deleted).count() > 1 {
                            live_para_hits += 2;
                        }
                    }
                }
                let t = match paras {
                    None => article_text(law, a),
                    Some(ps) => paras_text(law, a, ps),
                };
                got.extend(fine_caps(&t));
            }
        }
        let dup_target = live_arts > 1
            || law.dup_articles.contains(&code)
            || live_para_hits > 1
            || match paras {
                None => law.dup_paras.iter().any(|&(ac, _)| ac == code),
                Some(ps) => ps.iter().any(|&pno| law.dup_paras.contains(&(code, pno))),
            };
        let (whole, whole_dup) = if !got.is_empty() || paras.is_none() {
            (got.clone(), dup_target)
        } else {
            let (w, _, wd) = self.art_caps_f(li, code, &None, false);
            (w, dup_target || wd)
        };
        let fell = malformed || (got.is_empty() && paras.is_some() && !whole.is_empty());
        let dup = !whole.is_empty() && whole_dup;
        let r = (whole, fell, dup);
        self.m.arts.insert(key, r.clone());
        r
    }
    fn lookup(&self, name: &str) -> Option<usize> {
        self.c.byname.get(&rm_ws(name)).copied()
    }
    /// 이 글에서 `「X」(이하 “법”이라 한다)` 로 약칭을 정의하면, `법 제N조` 는 모법이 아니라 X 를 가리킨다(#867).
    fn parent_target(&self, text: &str, parent: Option<usize>) -> Option<usize> {
        let mut defined = false;
        let mut target = None;
        for am in alias_def().finditer(text) {
            if rm_ws(am.gs(2)) == "법" {
                defined = true;
                if target.is_none() {
                    target = self.lookup(am.gs(1));
                }
            }
        }
        if defined {
            target
        } else {
            parent
        }
    }
    fn usable(&self, tl: Option<usize>, ctx_ok: bool) -> Option<usize> {
        tl.filter(|&i| ctx_ok || !self.law(i).context)
    }
    fn unit_caps(
        &mut self,
        text: &str,
        parent: Option<usize>,
        why: Option<&mut bool>,
        dup_out: Option<&mut bool>,
        ctx_ok: bool,
    ) -> Vec<BigInt> {
        let mut caps = Vec::new();
        let mut fb = false;
        let mut dup = false;
        for m in cited_law().finditer(text) {
            if let Some(tl) = self.usable(self.lookup(m.gs(1)), ctx_ok) {
                let codes = self.law(tl).codes_sorted.clone();
                for (code, paras, bad) in
                    chain_cites_at(text, code_of(m.gs(2), m.g(3)), m.end(), &codes)
                {
                    let (c, f, d) = self.art_caps_f(tl, code, &paras, bad);
                    caps.extend(c);
                    fb |= f;
                    dup |= d;
                }
            }
        }
        if let Some(p) = self.usable(self.parent_target(text, parent), ctx_ok) {
            let codes = self.law(p).codes_sorted.clone();
            for (code, paras, bad) in parent_cites_ex(text, &codes) {
                let (c, f, d) = self.art_caps_f(p, code, &paras, bad);
                caps.extend(c);
                fb |= f;
                dup |= d;
            }
        }
        if let Some(w) = why {
            *w |= fb;
        }
        if let Some(d) = dup_out {
            *d |= dup;
        }
        caps
    }
    fn fine_codes(&mut self, text: &str, parent: Option<usize>) -> HashSet<(usize, i64)> {
        let mut out = HashSet::new();
        for m in cited_law().finditer(text) {
            if let Some(tl) = self.lookup(m.gs(1)) {
                let codes = self.law(tl).codes_sorted.clone();
                for (c, _, _) in chain_cites_at(text, code_of(m.gs(2), m.g(3)), m.end(), &codes) {
                    if !self.art_caps(tl, c, &None).is_empty() {
                        out.insert((tl, c));
                    }
                }
            }
        }
        if let Some(p) = self.parent_target(text, parent) {
            let codes = self.law(p).codes_sorted.clone();
            for c in parent_codes(text, &codes) {
                if !self.art_caps(p, c, &None).is_empty() {
                    out.insert((p, c));
                }
            }
        }
        out
    }
    fn fine_articles(
        &mut self,
        li: usize,
    ) -> std::sync::Arc<Vec<(i64, Vec<BigInt>, HashSet<i64>)>> {
        if let Some(v) = self.m.fa.get(&li) {
            return v.clone();
        }
        let mut fa = Vec::new();
        for a in &self.law(li).articles {
            if !self.law(li).art_live(a) {
                continue;
            }
            let txt = article_text(self.law(li), a);
            let caps = fine_caps(&txt);
            if !caps.is_empty() {
                let mut refs: HashSet<i64> = art_no()
                    .finditer(&txt)
                    .iter()
                    .map(|m| code_of(m.gs(1), m.g(2)))
                    .collect();
                refs.remove(&a.code);
                fa.push((a.code, caps, refs));
            }
        }
        let v = std::sync::Arc::new(fa);
        self.m.fa.insert(li, v.clone());
        v
    }
    fn offense_refs(&self, text: &str, alias: Option<usize>) -> HashSet<(usize, i64)> {
        let mut out = HashSet::new();
        for m in cited_law().finditer(text) {
            if let Some(tl) = self.lookup(m.gs(1)) {
                let codes = &self.law(tl).codes_sorted;
                for (c, _, _) in chain_cites_at(text, code_of(m.gs(2), m.g(3)), m.end(), codes) {
                    out.insert((tl, c));
                }
            }
        }
        if let Some(a) = alias {
            let codes = &self.law(a).codes_sorted;
            for c in parent_codes(text, codes) {
                out.insert((a, c));
            }
        }
        out
    }
}

struct Local {
    basis: Vec<usize>,
    alias: Option<usize>,
    titles: HashMap<i64, String>,
}

fn local_basis(w: &W, li: usize, ulist: &[(i64, i64, i64, String)]) -> Local {
    let mut alias: Option<usize> = None;
    let mut names: Vec<String> = Vec::new();
    for (code, _, _, text) in ulist {
        for am in alias_def().finditer(text) {
            if rm_ws(am.gs(2)) == "법" && alias.is_none() {
                alias = w.lookup(am.gs(1));
            }
        }
        if *code == 1000 {
            names.extend(lawname().finditer(text).iter().map(|m| rm_ws(m.gs(1))));
        }
    }
    let mut basis = Vec::new();
    let cands: Vec<Option<usize>> = names
        .iter()
        .map(|n| w.c.byname.get(n).copied())
        .chain(std::iter::once(alias))
        .collect();
    for tl in cands.into_iter().flatten() {
        if tl != li && w.c.levels[tl] == 1 && !basis.contains(&tl) {
            basis.push(tl);
        }
    }
    let mut titles = HashMap::new();
    for a in &w.law(li).articles {
        titles.insert(a.code, a.title.clone());
    }
    Local {
        basis,
        alias,
        titles,
    }
}

fn big(v: i64) -> BigInt {
    BigInt::from(v)
}

fn sorted_unique_ints(v: &[BigInt]) -> J {
    let mut v = v.to_vec();
    v.sort();
    v.dedup();
    J::Arr(v.into_iter().map(J::Int).collect())
}

fn n_unique(v: &[BigInt]) -> usize {
    let s: HashSet<&BigInt> = v.iter().collect();
    s.len()
}

fn local_records(
    w: &mut W,
    li: usize,
    local: &Local,
    ulist: &[(i64, i64, i64, String)],
    code: i64,
    pno: i64,
    ino: i64,
    text: &str,
) -> Vec<J> {
    let l = w.law(li);
    let title = local.titles.get(&code).map(|s| s.as_str()).unwrap_or("");
    let fines = local_fines(text, title);
    if fines.is_empty() {
        return vec![];
    }
    let mut cited_dup = false;
    let cited = w.unit_caps(text, local.alias, None, Some(&mut cited_dup), true);
    let sub: Vec<&str> = ulist
        .iter()
        .filter(|(c, p, i, _)| {
            *c == code && (if pno != 0 { *p == pno } else { true }) && (ino == 0 || *i == ino)
        })
        .map(|u| u.3.as_str())
        .collect();
    let sub = sub.join(" ");
    let refs = w.offense_refs(&sub, local.alias);
    let mut bcaps: Vec<BigInt> = Vec::new();
    let mut fallback: Vec<BigInt> = Vec::new();
    let any_basis = refs.iter().any(|(lid, _)| local.basis.contains(lid));
    for &tl in &local.basis {
        let mine: HashSet<i64> = refs
            .iter()
            .filter(|(lid, _)| *lid == tl)
            .map(|x| x.1)
            .collect();
        for (acode, caps, arefs) in w.fine_articles(tl).iter() {
            if !mine.is_empty() && (mine.contains(acode) || !mine.is_disjoint(arefs)) {
                bcaps.extend(caps.iter().cloned());
            } else if !any_basis && title.contains("과태료") {
                fallback.extend(caps.iter().cloned());
            }
        }
    }
    let mut recs = Vec::new();
    for (v, kind) in fines {
        let auths: Vec<(&str, BigInt)> = if kind == Kind::Evasion {
            vec![("local-evasion", big(EVASION_TIMES))]
        } else {
            let base = if kind == Kind::Facility {
                ("local-facility", big(LOCAL_FACILITY))
            } else {
                ("local-ordinance", big(LOCAL_ORDINANCE))
            };
            let mut a = vec![base];
            a.extend(cited.iter().map(|c| ("cited", c.clone())));
            a.extend(bcaps.iter().map(|c| ("basis-law", c.clone())));
            if kind == Kind::Ordinance {
                a.extend(fallback.iter().map(|c| ("basis-law", c.clone())));
            }
            a
        };
        // max: 같은 값이면 앞의 것
        let mut best = 0;
        for (k, a) in auths.iter().enumerate() {
            if a.1 > auths[best].1 {
                best = k;
            }
        }
        let (src, cap) = auths[best].clone();
        let caps_only: Vec<BigInt> = auths.iter().map(|a| a.1.clone()).collect();
        let mut srcs: Vec<&str> = auths.iter().map(|a| a.0).collect();
        srcs.sort();
        srcs.dedup();
        // #867: cited 뿐 아니라 근거법 상한(bcaps·fallback)이 갈려도 모호로 표시한다.
        let mut amb = n_unique(&cited) > 1 || cited_dup;
        if kind != Kind::Evasion {
            let mut law_caps_all: Vec<BigInt> = bcaps.clone();
            if kind == Kind::Ordinance {
                law_caps_all.extend(fallback.iter().cloned());
            }
            if n_unique(&law_caps_all) > 1 {
                amb = true;
            }
        }
        let mut rec = vec![
            ("law", J::s(&l.id)),
            ("law_name", J::s(&l.name)),
            ("art", J::i(code)),
            ("para", J::i(pno)),
            ("item", J::i(ino)),
            ("amount", J::Int(v)),
            ("cap", J::Int(cap)),
            ("src", J::s(src)),
            ("ambiguous", J::Bool(amb)),
            ("text", J::s(crate::pyre::head(text, 200))),
            ("auths", sorted_unique_ints(&caps_only)),
            ("auth_srcs", J::Arr(srcs.into_iter().map(J::s).collect())),
        ];
        if kind == Kind::Evasion {
            rec.push(("unit", J::s("배")));
        }
        recs.push(J::obj(rec));
    }
    recs
}

fn pick(caps: &[BigInt], lv: i64, text: &str) -> Option<(BigInt, &'static str)> {
    if !caps.is_empty() {
        return Some((caps.iter().max().unwrap().clone(), "cited"));
    }
    if lv >= 5 {
        let fac = text.contains("공공시설") && facility_misuse().is_search(text);
        return Some(if fac {
            (big(LOCAL_FACILITY), "local-facility")
        } else {
            (big(LOCAL_ORDINANCE), "local-ordinance")
        });
    }
    None
}

/// check_fines 의 법령 하나 몫 (lv >= 2, 문맥 아님)
pub fn law_fines(c: &Ctx, memo: &mut Memo, li: usize) -> Vec<J> {
    let mut w = W { c, m: memo };
    let l = w.law(li);
    let mut out = Vec::new();
    if l.context || l.out_of_sem_scope() {
        // 보조 문서(`own_name` 삼단비교 포함, #20)의 별표까지 문서 이름으로 스캔하지 않는다.
        return out;
    }
    let lv = c.levels[li];
    if lv < 2 {
        return out;
    }
    let nm = rm_ws(&l.name);
    let base = nm
        .strip_suffix("시행규칙")
        .or_else(|| nm.strip_suffix("시행령"));
    let parent = base.and_then(|b| c.byname.get(b).copied());
    // 별표 번호 → 인용 단위들. #754: 예전에는 번호 하나로 상한을 한데 모아 최대값을 모든 행에 썼고,
    // 본문에서 인용되지 않은 별표는 통째로 건너뛰었다. 이제 인용마다 상한을 따로 두고 표시한다.
    let mut annex_ctx: HashMap<i64, Vec<AnnexCite>> = HashMap::new();
    let ulist = units(l);
    let local = if lv == 5 {
        Some(local_basis(&w, li, &ulist))
    } else {
        None
    };
    for (code, pno, ino, text) in &ulist {
        let mut seen_here: Vec<i64> = Vec::new();
        for m in annex_ref().finditer(text) {
            let k = code_of(m.gs(1), m.g(2));
            if seen_here.contains(&k) {
                continue;
            }
            seen_here.push(k);
            let mut add_dup = false;
            let add = w.unit_caps(text, parent, None, Some(&mut add_dup), true);
            annex_ctx.entry(k).or_default().push(AnnexCite {
                caps: add,
                art: *code,
                text: text.clone(),
                dup: add_dup,
            });
        }
        if let Some(local) = &local {
            out.extend(local_records(
                &mut w, li, local, &ulist, *code, *pno, *ino, text,
            ));
            continue;
        }
        let fines = sentence_fines(text);
        if fines.is_empty() {
            continue;
        }
        let mut caps_dup = false;
        let caps = w.unit_caps(text, parent, None, Some(&mut caps_dup), true);
        let (cap, src) = match pick(&caps, lv, text) {
            Some(x) => x,
            None => continue,
        };
        for v in fines {
            out.push(J::obj(vec![
                ("law", J::s(&l.id)),
                ("law_name", J::s(&l.name)),
                ("art", J::i(*code)),
                ("para", J::i(*pno)),
                ("item", J::i(*ino)),
                ("amount", J::Int(v)),
                ("cap", J::Int(cap.clone())),
                ("src", J::s(src)),
                ("ambiguous", J::Bool(n_unique(&caps) > 1 || caps_dup)),
                ("text", J::s(crate::pyre::head(text, 200))),
            ]));
        }
    }
    for ax in &l.annexes {
        // 과징금 부과기준 표도 본문을 남기지만(#224) 과태료 없는 과징금 표는 건너뛴다
        if ax.kind != 1
            || ax.text.is_empty()
            || (!ax.text.contains("과태료") && ax.title.contains("과징금"))
        {
            continue;
        }
        // 인용 단위가 여럿이고 상한이 갈리면 한데 섞지 않고 표시한다(#754).
        let cites: Vec<AnnexCite> = annex_ctx.get(&ax.code).cloned().unwrap_or_default();
        let art0 = cites.first().map(|x| x.art).unwrap_or(0);
        let txt0 = cites.first().map(|x| x.text.clone()).unwrap_or_default();
        let dup_number = l
            .annexes
            .iter()
            .filter(|x| x.kind == 1 && x.code == ax.code)
            .count()
            > 1;
        let mut caps: Vec<BigInt> = Vec::new();
        let mut caps_differ = false;
        let mut annex_cite_dup = false;
        for (i, c) in cites.iter().enumerate() {
            caps.extend(c.caps.iter().cloned());
            annex_cite_dup |= c.dup;
            if i > 0 && c.caps != cites[0].caps {
                caps_differ = true;
            }
        }
        let pk = if caps.is_empty() {
            None
        } else {
            pick(&caps, lv, &txt0)
        };
        let t = ax.text.as_str();
        let tl = Lines::new(t);
        for (v, p) in table_fine_hits_b(t, &tl) {
            let mut row = row_text(&tl, p);
            let mut why = false;
            let mut row_dup = false;
            // #817: 행이 인용한 상한을 찾지 못해 별표 전체 상한으로 떨어지면 그 사실을 표시한다.
            let cited_row = cited_parent().is_search(&row) || cited_law().is_search(&row);
            let mut rcaps = if cited_row {
                w.unit_caps(&row, parent, Some(&mut why), Some(&mut row_dup), true)
            } else {
                vec![]
            };
            let (lo, hi) = row_span(&tl, p);
            let mut near = false;
            let mut all: HashSet<(usize, i64)> = HashSet::new();
            for ln in &tl.lines[lo..=hi] {
                all.extend(w.fine_codes(ln, parent));
            }
            if all.len() > 1 {
                let li_ = tl.line_of(p);
                let mut lj = None;
                let mut k = li_ as i64;
                while k >= lo as i64 {
                    if !w.fine_codes(tl.lines[k as usize], parent).is_empty() {
                        lj = Some(k as usize);
                        break;
                    }
                    k -= 1;
                }
                if let Some(lj) = lj {
                    let mut why2 = false;
                    let mut dup2 = false;
                    let new =
                        w.unit_caps(tl.lines[lj], parent, Some(&mut why2), Some(&mut dup2), true);
                    if !new.is_empty() {
                        rcaps = new;
                        why = why2;
                        row_dup = dup2;
                        row = tl.lines[lj].to_string();
                        near = lj != li_;
                    }
                }
            }
            let (rcap, rsrc, ramb, fb, reasons): (BigInt, String, bool, bool, Vec<&str>);
            if !rcaps.is_empty() {
                let mut r = Vec::new();
                if n_unique(&rcaps) > 1 {
                    r.push("caps-differ");
                }
                if row_dup {
                    r.push("duplicate-target");
                }
                if near {
                    r.push("near-line");
                }
                if dup_number {
                    r.push("annex-duplicate-number");
                }
                rcap = rcaps.iter().max().unwrap().clone();
                rsrc = "annex-row".into();
                ramb = !r.is_empty();
                fb = why;
                reasons = r;
            } else {
                let (cap, src) = match &pk {
                    Some(x) => x.clone(),
                    None => continue,
                };
                let mut r = Vec::new();
                if n_unique(&caps) > 1 {
                    r.push("caps-differ");
                }
                if annex_cite_dup {
                    r.push("duplicate-target");
                }
                if caps_differ {
                    r.push("annex-caps-differ");
                }
                if dup_number {
                    r.push("annex-duplicate-number");
                }
                if cited_row {
                    r.push("row-caps-missing");
                }
                rcap = cap;
                rsrc = format!("annex-{}", src);
                ramb = !r.is_empty();
                fb = why || cited_row;
                reasons = r;
            }
            out.push(J::obj(vec![
                ("law", J::s(&l.id)),
                ("law_name", J::s(&l.name)),
                ("art", J::i(art0)),
                ("para", J::i(0)),
                ("item", J::i(0)),
                ("amount", J::Int(v)),
                ("cap", J::Int(rcap)),
                ("src", J::Str(rsrc)),
                ("ambiguous", J::Bool(ramb)),
                (
                    "amb_reason",
                    J::Arr(reasons.into_iter().map(J::s).collect()),
                ),
                ("para_fallback", J::Bool(fb)),
                ("row", J::s(crate::pyre::head(&row, 150))),
                ("row_caps", sorted_unique_ints(&rcaps)),
                (
                    "text",
                    J::Str(format!(
                        "[별표 {}] {}: {}",
                        num_integer::Integer::div_floor(&ax.code, &1000),
                        ax.title,
                        crate::pyre::head(&txt0, 150)
                    )),
                ),
            ]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// fine_text 에 합쳐진 비현행 호·목 금액은 조·항 조회 모두에서 빠진다 (#33).
    #[test]
    fn issue_33_fine_text_filters_item_and_sub_amounts() {
        use crate::laws::{Item, Para, Sub};
        let mk = |expired: bool, deleted_sub: bool| {
            let a = Article {
                code: 10000,
                paras: vec![Para { no: 1, text: String::new(), items: vec![
                    Item { no: 1000, text: "100만원 이하의 과태료를 부과한다.".into(), ..Default::default() },
                    Item { no: 2000, text: "900만원 이하의 과태료를 부과한다.".into(),
                        subs: vec![Sub { text: "700만원 이하의 과태료를 부과한다.".into(), deleted: deleted_sub }],
                        ..Default::default() },
                ], ..Default::default() }],
                fine_text: Some((
                    "100만원 이하의 과태료를 부과한다. 900만원 이하의 과태료를 부과한다. 700만원 이하의 과태료를 부과한다.".into(),
                    vec![(1, "100만원 이하의 과태료를 부과한다. 900만원 이하의 과태료를 부과한다. 700만원 이하의 과태료를 부과한다.".into())],
                )),
                ..Default::default()
            };
            Law {
                expired: if expired {
                    vec![(10000, 1, 2000, true)]
                } else {
                    vec![]
                },
                articles: vec![a],
                ..Default::default()
            }
        };
        for (expired, deleted_sub, expected) in [
            (true, false, vec!["100만원"]),
            (false, true, vec!["100만원", "900만원"]),
            (false, false, vec!["100만원", "900만원", "700만원"]),
        ] {
            let law = mk(expired, deleted_sub);
            for text in [
                article_text(&law, &law.articles[0]),
                paras_text(&law, &law.articles[0], &[1]),
            ] {
                for amount in ["100만원", "900만원", "700만원"] {
                    assert_eq!(
                        text.contains(amount),
                        expected.contains(&amount),
                        "{expired} {deleted_sub}: {text}"
                    );
                }
            }
        }
    }

    /// 빈 문맥 트리의 삭제 표지는 적재 후에도 fine_text 차단에 쓰인다 (#33).
    #[test]
    fn issue_33_context_skeleton_excludes_unknown_child_composition() {
        let mk = |expired: bool, deleted_sub: bool| {
            let rows = if expired {
                serde_json::json!([[10000, 1, 2000, [2020, 1, 1], true]])
            } else {
                serde_json::json!([])
            };
            let raw = serde_json::json!({"id":"L", "name":"시험법", "context":true, "annexes":[], "expired":rows,
                "articles":[{"code":10000, "text":"", "paras":[{"no":1, "text":"", "items":[
                    {"no":1000, "text":"", "subs":[]},
                    {"no":2000, "text":"", "subs":[{"text":"", "deleted":deleted_sub}]}
                ]}], "fine_text":{"all":"100만원 이하의 과태료를 부과한다. 900만원 이하의 과태료를 부과한다.",
                    "paras":[[1,"100만원 이하의 과태료를 부과한다. 900만원 이하의 과태료를 부과한다."]]}}]});
            Law::from_value(&raw)
        };
        for (expired, deleted_sub) in [(true, false), (false, true), (false, false)] {
            let law = mk(expired, deleted_sub);
            assert!(law.articles[0].paras.is_empty());
            for text in [
                article_text(&law, &law.articles[0]),
                paras_text(&law, &law.articles[0], &[1]),
            ] {
                assert_eq!(text.contains("900만원"), !expired && !deleted_sub, "{text}");
                assert_eq!(text.contains("100만원"), !expired && !deleted_sub, "{text}");
            }
        }
    }

    /// 만료 항의 본문과 fine_text 는 빠지고 현행 항의 상한은 남는다 (#33).
    #[test]
    fn issue_33_expired_para_does_not_enter_fine_cap() {
        use crate::laws::Para;
        let a = Article {
            code: 10000,
            title: "과태료".into(),
            paras: vec![
                Para {
                    no: 1,
                    text: "100만원 이하의 과태료를 부과한다.".into(),
                    ..Default::default()
                },
                Para {
                    no: 2,
                    text: "900만원 이하의 과태료를 부과한다.".into(),
                    ..Default::default()
                },
            ],
            fine_text: Some((
                "100만원 이하의 과태료를 부과한다. 900만원 이하의 과태료를 부과한다.".into(),
                vec![
                    (1, "100만원 이하의 과태료를 부과한다.".into()),
                    (2, "900만원 이하의 과태료를 부과한다.".into()),
                ],
            )),
            ..Default::default()
        };
        let law = Law {
            expired: vec![(10000, 2, 0, true)],
            articles: vec![a],
            ..Default::default()
        };
        let ctx = Ctx::new(std::slice::from_ref(&law));
        let mut memo = Memo::default();
        let mut w = W {
            c: &ctx,
            m: &mut memo,
        };
        let live = fine_caps("100만원 이하의 과태료를 부과한다.");
        let expired = fine_caps("900만원 이하의 과태료를 부과한다.");
        let caps = w.art_caps(0, 10000, &None);
        assert!(
            caps.iter().any(|v| live.contains(v)),
            "현행 항의 상한이 빠짐: {caps:?}"
        );
        assert!(
            caps.iter().all(|v| !expired.contains(v)),
            "만료 항의 상한이 남음: {caps:?}"
        );
        assert!(paras_text(&law, &law.articles[0], &[2]).is_empty());
        assert!(w
            .art_caps(0, 10000, &Some(vec![2]))
            .iter()
            .all(|v| !expired.contains(v)));
        assert!(!w.art_caps(0, 10000, &Some(vec![1])).is_empty());

        // 문맥 골격에서 항 트리가 없어도 fine_text 의 만료 항은 되살리지 않는다 (#33).
        let skeleton = Article {
            code: 10000,
            fine_text: Some((
                "100만원 이하의 과태료를 부과한다. 900만원 이하의 과태료를 부과한다.".into(),
                vec![
                    (1, "100만원 이하의 과태료를 부과한다.".into()),
                    (2, "900만원 이하의 과태료를 부과한다.".into()),
                ],
            )),
            ..Default::default()
        };
        let text = article_text(&law, &skeleton);
        assert!(
            text.contains("100만원") && !text.contains("900만원"),
            "{text}"
        );
        assert!(paras_text(&law, &skeleton, &[2]).is_empty());
    }

    /// 시행 전·비의미 조와 연혁 문서는 빠지고 현행 조는 남는다 (#33).
    #[test]
    fn issue_33_fine_articles_collects_only_live_articles() {
        let article = |code, future, no_sem| Article {
            code,
            title: "과태료".into(),
            text: Some(format!(
                "제{}조 100만원 이하의 과태료를 부과한다.",
                code / 1000
            )),
            future,
            no_sem,
            ..Default::default()
        };
        let law = Law {
            articles: vec![
                article(1000, false, false),
                article(2000, true, false),
                article(3000, false, true),
                article(4000, false, false),
            ],
            expired: vec![(4000, 0, 0, true)],
            ..Default::default()
        };
        let old = Law {
            old_version: true,
            articles: vec![article(5000, false, false)],
            ..Default::default()
        };
        let laws = [law, old];
        let ctx = Ctx::new(&laws);
        let mut memo = Memo::default();
        let mut w = W {
            c: &ctx,
            m: &mut memo,
        };
        let codes: Vec<_> = w
            .fine_articles(0)
            .iter()
            .map(|(code, _, _)| *code)
            .collect();
        assert_eq!(codes, [1000]);
        assert!(w.fine_articles(1).is_empty());
    }

    /// #817: 조 본문이 있어도 `fine_text` 를 함께 쓰고, 삭제된 항의 `fine_text` 본문은 빼낸다.
    #[test]
    fn fine_text_used_with_body_and_skips_deleted_paras() {
        use crate::laws::Para;
        let a = Article {
            code: 10000,
            title: "과태료".into(),
            text: Some("제10조(과태료) 100만원 이하의 과태료를 부과한다.".into()),
            paras: vec![Para {
                no: 1,
                text: "① 200만원 이하의 과태료를 부과한다.".into(),
                ..Default::default()
            }],
            fine_text: Some((
                "제10조(과태료) 300만원 이하의 과태료를 부과한다.".into(),
                vec![(1, "300만원 이하의 과태료를 부과한다.".into())],
            )),
            ..Default::default()
        };
        let all = article_text(&Law::default(), &a);
        assert!(
            all.contains("100만원") && all.contains("200만원") && all.contains("300만원"),
            "본문이 있으면 fine_text 상한이 사라짐: {all}"
        );

        let ctx_art = Article {
            code: 10000,
            title: "과태료".into(),
            text: Some(String::new()),
            deleted_paras: vec![2],
            fine_text: Some((
                "제10조(과태료) 100만원 이하의 과태료를 부과한다. 900만원 이하의 과태료를 부과한다.".into(),
                vec![
                    (1, "100만원 이하의 과태료를 부과한다.".into()),
                    (2, "900만원 이하의 과태료를 부과한다.".into()),
                ],
            )),
            ..Default::default()
        };
        let all = article_text(&Law::default(), &ctx_art);
        assert!(
            all.contains("100만원") && !all.contains("900만원"),
            "삭제된 항의 본문이 fine_text 로 되살아남: {all}"
        );
        assert!(
            !paras_text(&Law::default(), &ctx_art, &[2]).contains("900만원"),
            "삭제된 항을 골라 냄"
        );
        assert!(paras_text(&Law::default(), &ctx_art, &[1]).contains("100만원"));
    }

    /// #754: 삭제된 항·호·목의 본문은 현행 상한으로 수집하지 않는다.
    #[test]
    fn article_text_and_paras_text_skip_deleted_units() {
        use crate::laws::{Item, Para, Sub};
        let a = Article {
            code: 10000,
            title: "과태료".into(),
            text: Some("제10조(과태료)".into()),
            paras: vec![
                Para {
                    no: 1,
                    text: "① 100만원 이하의 과태료를 부과한다.".into(),
                    ..Default::default()
                },
                Para {
                    no: 2,
                    text: "② 900만원 이하의 과태료를 부과한다.".into(),
                    deleted: true,
                    ..Default::default()
                },
                Para {
                    no: 3,
                    text: "③ 다음 각 호의 어느 하나에 해당하는 자".into(),
                    items: vec![
                        Item {
                            no: 1,
                            text: "500만원 이하의 과태료를 부과한다.".into(),
                            ..Default::default()
                        },
                        Item {
                            no: 2,
                            text: "700만원 이하의 과태료를 부과한다.".into(),
                            deleted: true,
                            ..Default::default()
                        },
                        Item {
                            no: 3,
                            text: "다음 목에 해당하는 자".into(),
                            subs: vec![
                                Sub {
                                    text: "800만원 이하의 과태료를 부과한다.".into(),
                                    deleted: true,
                                },
                                Sub {
                                    text: "600만원 이하의 과태료를 부과한다.".into(),
                                    deleted: false,
                                },
                            ],
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let all = article_text(&Law::default(), &a);
        for gone in ["900만원", "700만원", "800만원"] {
            assert!(
                !all.contains(gone),
                "삭제된 항·호·목의 금액이 남음: {gone} / {all}"
            );
        }
        for kept in ["100만원", "500만원", "600만원"] {
            assert!(all.contains(kept), "현행 본문이 빠짐: {kept} / {all}");
        }
        let two = paras_text(&Law::default(), &a, &[2]);
        assert!(
            !two.contains("900만원"),
            "삭제된 항의 본문을 골라 냄: {two}"
        );
        let three = paras_text(&Law::default(), &a, &[3]);
        assert!(
            !three.contains("700만원") && !three.contains("800만원"),
            "{three}"
        );
        assert!(
            three.contains("500만원") && three.contains("600만원"),
            "{three}"
        );
    }

    #[test]
    fn ctx_byname_preserves_non_context_over_later_context_shadow() {
        let raw = Law {
            id: "RAW".into(),
            name: "과태료시험법".into(),
            context: false,
            ..Default::default()
        };
        let shadow = Law {
            id: "CTX".into(),
            name: "과태료 시험법".into(),
            context: true,
            ..Default::default()
        };
        let laws = [raw, shadow];
        let ctx = Ctx::new(&laws);
        assert_eq!(ctx.byname.get("과태료시험법"), Some(&0));
    }

    #[test]
    fn manwon_table_skips_seq_number_and_threshold_cells() {
        let table = "(단위: 만원)\n\
│ 순번 │ 위반행위 │ 1차 │ 2차 │\n\
───────────────────────────────\n\
│ 1 │ 신고 미이행 │ 100 │ 200 │\n\
│ 2 │ 거짓 보고 │ 300 │ 500 │\n";
        let fines = table_fines(table);
        let expected: Vec<BigInt> = [1_000_000, 2_000_000, 3_000_000, 5_000_000]
            .into_iter()
            .map(BigInt::from)
            .collect();
        assert_eq!(
            fines, expected,
            "순번 1·2는 과태료 금액으로 오탐되면 안 됨 (#542)"
        );
    }

    #[test]
    fn table_fines_handles_heavy_borders_decimal_manwon_and_cheonwon_units() {
        let heavy = "(단위: 만원)\n┃ 순번 ┃ 위반행위 ┃ 과태료 ┃\n┃ 1 ┃ 신고 미이행 ┃ 500 ┃\n│ 2 │ 지연 보고 │ 12.5 │\n";
        assert_eq!(
            table_fines(heavy),
            vec![BigInt::from(5_000_000), BigInt::from(125_000)]
        );
        let cheon = "(단위: 천원)\n│ 순번 │ 위반행위 │ 금액 │\n│ 1 │ 신고 미이행 │ 500 │\n";
        assert_eq!(table_fines(cheon), vec![BigInt::from(500_000)]);
    }

    #[test]
    fn context_parent_caps_para_ranges_and_article_chains_match_raw_build() {
        use crate::laws::{Annex, Para};

        let make_parent = |context: bool| Law {
            id: "L_PARENT".into(),
            name: "과태료상한시험법".into(),
            kind: Some("법률".into()),
            context,
            codes_sorted: vec![10000, 20000],
            articles: vec![
                Article {
                    code: 10000,
                    title: "과태료".into(),
                    text: Some("제10조(과태료)".into()),
                    paras: vec![
                        Para {
                            no: 1,
                            text: "① 100만원 이하의 과태료를 부과한다.".into(),
                            ..Default::default()
                        },
                        Para {
                            no: 2,
                            text: "② 100만원 이하의 과태료를 부과한다.".into(),
                            ..Default::default()
                        },
                        Para {
                            no: 3,
                            text: "③ 100만원 이하의 과태료를 부과한다.".into(),
                            ..Default::default()
                        },
                        Para {
                            no: 4,
                            text: "④ 1천만원 이하의 과태료를 부과한다.".into(),
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
                Article {
                    code: 20000,
                    title: "과태료2".into(),
                    text: Some("제20조(과태료2)".into()),
                    paras: vec![Para {
                        no: 1,
                        text: "① 800만원 이하의 과태료를 부과한다.".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let make_decree = || {
            Law {
            id: "L_DEC".into(),
            name: "과태료상한시험법 시행령".into(),
            kind: Some("대통령령".into()),
            context: false,
            codes_sorted: vec![8000, 9000, 10000],
            articles: vec![
                Article {
                    code: 8000,
                    title: "과태료의 부과기준".into(),
                    text: Some("제8조(과태료의 부과기준)".into()),
                    paras: vec![Para {
                        no: 1,
                        text: "① 법 제10조제1항에 따른 과태료의 부과기준은 별표 1과 같으며 500만원으로 한다.".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                Article {
                    code: 9000,
                    title: "복수 조문 부과기준".into(),
                    text: Some(
                        "제9조(복수 조문 부과기준) 법 제10조제1항 및 제2항, 제20조제1항에 따른 과태료는 500만원으로 한다."
                            .into(),
                    ),
                    ..Default::default()
                },
                Article {
                    code: 10000,
                    title: "법명 사슬 부과기준".into(),
                    text: Some(
                        "제10조(법명 사슬 부과기준) 「과태료상한시험법」 제10조제1항 및 제20조제1항에 따른 과태료는 500만원으로 한다."
                            .into(),
                    ),
                    ..Default::default()
                },
            ],
            annexes: vec![Annex {
                kind: 1,
                code: 1000,
                title: "과태료의 부과기준".into(),
                text: "(단위: 만원)\n┃ 순번 ┃ 위반행위 ┃ 과태료 ┃\n┃ 1 ┃ 법 제10조제1항부터 제3항까지 위반 ┃ 500 ┃\n┃ 2 ┃ 법 제10조제3항부터 제1항까지 위반 ┃ 500 ┃\n".into(),
            }],
            ..Default::default()
        }
        };

        let raw_laws = [make_parent(false), make_decree()];
        let ctx_laws = [make_parent(true), make_decree()];
        let raw_ctx = Ctx::new(&raw_laws);
        let ctx_ctx = Ctx::new(&ctx_laws);
        let mut m1 = Memo::default();
        let mut m2 = Memo::default();
        let out_raw: Vec<String> = law_fines(&raw_ctx, &mut m1, 1)
            .into_iter()
            .map(|j| j.dump())
            .collect();
        let out_ctx: Vec<String> = law_fines(&ctx_ctx, &mut m2, 1)
            .into_iter()
            .map(|j| j.dump())
            .collect();
        assert_eq!(out_raw.len(), 5);
        assert_eq!(
            out_raw, out_ctx,
            "--context 모법 전달 시에도 --raw 단독과 동일한 fines 결과가 나와야 함 (#617)"
        );

        let recs: Vec<serde_json::Value> = out_ctx
            .iter()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        // 제8조제1항: 상한 100만원 < 부과 500만원
        assert_eq!(recs[0]["cap"], 1_000_000);
        // 제9조: 법 제10조제1항 및 제2항, 제20조제1항 → 상한 max(100만, 800만) = 800만원
        assert_eq!(recs[1]["cap"], 8_000_000);
        // 제10조: 「과태료상한시험법」 제10조제1항 및 제20조제1항 → 상한 800만원
        assert_eq!(recs[2]["cap"], 8_000_000);
        // 별표 1: 법 제10조제1항부터 제3항까지 → 제4항(1천만원)이 섞이지 않고 100만원
        assert_eq!(recs[3]["cap"], 1_000_000);
        assert_eq!(recs[3]["row_caps"], serde_json::json!([1_000_000]));
        assert_eq!(recs[3]["para_fallback"], false);
        // 별표 1 둘째 줄: 법 제10조제3항부터 제1항까지 — 범위를 전개할 수 없으므로 조 전체 상한(1천만원)을
        // 쓰되, 항 지정을 지키지 못했다는 표시(para_fallback)가 남아야 한다 (#617).
        assert_eq!(recs[4]["cap"], 10_000_000);
        assert_eq!(
            recs[4]["para_fallback"], true,
            "해석 실패가 표지 없이 조 전체 상한으로 접힘"
        );
        assert_eq!(
            recs[4]["row_caps"],
            serde_json::json!([1_000_000, 10_000_000])
        );
    }

    #[test]
    fn cited_law_expands_parallel_and_range_article_chains_633() {
        // #633: 「법령명」 제10조 및 제11조 / 제10조부터 제12조까지 연쇄 인용의 과태료 상한이 모두 수집되어야 한다
        let laws = [Law {
            id: "L1".into(),
            name: "시험법".into(),
            kind: Some("법률".into()),
            context: false,
            articles: vec![
                Article {
                    code: 10000,
                    title: "과태료".into(),
                    text: Some("제10조(과태료) 100만원 이하의 과태료를 부과한다.".into()),
                    ..Default::default()
                },
                Article {
                    code: 11000,
                    title: "과태료".into(),
                    text: Some("제11조(과태료) 500만원 이하의 과태료를 부과한다.".into()),
                    ..Default::default()
                },
                Article {
                    code: 12000,
                    title: "과태료".into(),
                    text: Some("제12조(과태료) 1000만원 이하의 과태료를 부과한다.".into()),
                    ..Default::default()
                },
            ],
            annexes: vec![],
            codes_sorted: vec![10000, 11000, 12000],
            ..Default::default()
        }];
        let ctx = Ctx::new(&laws);
        let mut memo = Memo::default();
        let mut w = W {
            c: &ctx,
            m: &mut memo,
        };
        let caps_par = w.unit_caps(
            "「시험법」 제10조 및 제11조에 따른 과태료",
            None,
            None,
            None,
            false,
        );
        assert!(
            caps_par.contains(&BigInt::from(1_000_000i64)),
            "제10조 상한 누락: {caps_par:?}"
        );
        assert!(
            caps_par.contains(&BigInt::from(5_000_000i64)),
            "병렬 제11조 상한 누락: {caps_par:?}"
        );

        let caps_rng = w.unit_caps(
            "「시험법」 제10조부터 제12조까지에 따른 과태료",
            None,
            None,
            None,
            false,
        );
        assert!(
            caps_rng.contains(&BigInt::from(5_000_000i64)),
            "범위 중간 제11조 상한 누락: {caps_rng:?}"
        );
        assert!(
            caps_rng.contains(&BigInt::from(10_000_000i64)),
            "범위 끝 제12조 상한 누락: {caps_rng:?}"
        );

        let codes = w.fine_codes("「시험법」 제10조 및 제12조에 따른 과태료", None);
        assert!(
            codes.contains(&(0, 10000)) && codes.contains(&(0, 12000)),
            "fine_codes 병렬 인용 누락: {codes:?}"
        );
    }
}
