//! ksemcheck.py 의 문자열 정규화 함수들: unref, norm_np, canon, sort_conj, cond_atom, cond_lits, lemma,
//! exc_atom, deleg_atoms, family_key, level_of, ksem_label.

use crate::pyre::PyRe;
use crate::util::*;
use serde_json::Value;
use std::sync::OnceLock;

pub struct Rx {
    pub unref: PyRe,
    pub ws_run: PyRe,
    pub norm_np_det: PyRe,
    pub canon_tail: PyRe,
    pub cond_tail: PyRe,
    pub lemma_tail: PyRe,
    pub neg: PyRe,
    pub inline_exc: PyRe,
    pub exc_tail: PyRe,
    pub fault: PyRe,
    pub fault_prev_ok: PyRe,
    pub deleg: PyRe,
    pub deleg_tok: PyRe,
    pub deleg_notice: PyRe,
    // quantities
    pub ratio: PyRe,
    pub qty: PyRe,
    pub ratio2: PyRe,
    pub comp_ym: PyRe,
    pub comp_hm: PyRe,
    pub comp_krw: PyRe,
    pub comp_eok: PyRe,
    pub comp_man: PyRe,
    pub date: PyRe,
    pub rate: PyRe,
    pub paren: PyRe,
    // law_records
    pub body: PyRe,
    pub defin_qty: PyRe,
    pub nondef_qty: PyRe,
    pub bad_subj: PyRe,
    pub public_subj: PyRe,
    pub local_addr_official: PyRe,
    pub local_addr_benef: PyRe,
    pub local_addr_resident: PyRe,
    pub local_addr_ambig: PyRe,
    pub local_addr_thing: PyRe,
    pub local_addr_private: PyRe,
    pub local_addr_sanctioned: PyRe,
    pub local_addr_official_in: PyRe,
    pub local_addr_benef_in: PyRe,
    pub local_hortatory: PyRe,
    pub local_ref_law: PyRe,
    pub local_ref_ord: PyRe,
    pub local_strip: PyRe,
    pub local_quote: PyRe,
    pub anaph_cond: PyRe,
    pub para_cond: PyRe,
    pub each_item: PyRe,
    pub anaph: PyRe,
    pub kyungu_tail: PyRe,
    pub imgi: PyRe,
    pub dl_before: PyRe,
    pub dl_within: PyRe,
    pub dl_after: PyRe,
    pub scope: PyRe,
    pub def_inline_scope: PyRe,
    pub label_subj: PyRe,
    pub basis_ref: PyRe,
    pub rel_basis_ref: PyRe,
    pub term_word: PyRe,
    pub def_qt: PyRe,
    pub def_body_strip: PyRe,
    pub def_multi: PyRe,
    pub def_recite: PyRe,
    pub next_items: PyRe,
    pub qqual_num: PyRe,
    pub qsubj_word: PyRe,
    pub skip_title: PyRe,
}

pub fn rx() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| Rx {
        unref: PyRe::new(r"⟦R(\d+)⟧"),
        ws_run: PyRe::new(r"\s+"),
        norm_np_det: PyRe::anchored(r"(?:그|이|해당|당해|각)\s+"),
        canon_tail: PyRe::new(r"(?:하지|되지|지|하는|되는|한|된|하|인|이|가|는|은|하면|되면|면)$"),
        cond_tail: PyRe::new(r"\s*(?:경우|때)$"),
        lemma_tail: PyRe::new(r"(?:한다|된다|하|되|시키|받)$"),
        neg: PyRe::new(r"(?:이|가)?\s*(?:아닌|아니한|않은|없는|아니하는|않는)\s*(경우|때)$"),
        inline_exc: PyRe::new(r"(?:아니하고는|않고는|아니하고서는|제외하고는|제외하고|제외하며|외에는|외에도|외에|아니면)$"),
        exc_tail: PyRe::new(r"(?:(?:은|는|을|를)?\s*(?:제외하고는|제외하고|제외하며|제외한다|제외한)|(?:하지|되지)?\s*(?:아니하고는|않고는|아니하고서는|아니면)|(?:외에는|외에도|외에))$"),
        fault: PyRe::new(r"(?<![가-힣0-9])(당사자\s*쌍방|쌍방|채권자|채무자)의\s*(?:귀)?책임\s*(?:이\s*)?(있는|없는)\s*사유(?:로\s*인하여|로)?\s*"),
        fault_prev_ok: PyRe::new(r"(?:[가이은는을를에도]|에서|으로|로|에게|하여|하고|하거나|하면|되어|된|한|,)$"),
        // 병렬·선택 위임, 별표/별지 위임, 행정규칙 위임, 조례 위임(자치규칙 병렬 체인 보존 포함)을 함께 본다 (#579, #587, #93, #95).
        deleg: PyRe::new(r"(?<![가-힣0-9])((?:대통령령|총리령|[가-힣]*부령|고시|훈령|예규|지침|[가-힣]*조례|[가-힣]*규칙)(?:[ \t]*(?:또는|및|이나|나|와|과|,|ㆍ|·)[ \t]*(?:대통령령|총리령|[가-힣]*부령|고시|훈령|예규|지침|[가-힣]*조례|[가-힣]*규칙))*)(?:[ \t]*(?:별표[ \t]*\d+(?:[ \t]*의[ \t]*\d+)?|별지[ \t]*제[ \t]*\d+[ \t]*호(?:[ \t]*의[ \t]*\d+)?[ \t]*서식))?[ \t]*(?:으로써만|으로써|으로만|으로|로써만|로써|로만|로|만으로써|만으로|만이|이|가|에서는|에서만|에서|에[ \t]*의하여서만|에[ \t]*의하여서는|에[ \t]*의하여만|에[ \t]*의하여는|에[ \t]*의하여서|에[ \t]*의하여|에[ \t]*의해서만|에[ \t]*의해서는|에[ \t]*의해만|에[ \t]*의해서|에[ \t]*의해|에)[ \t]*(?:(?:따로|별도로|직접)[ \t]*)?(?:정하는|정한(?!다)|정할[ \t]*수[ \t]*있는|정하도록[ \t]*한(?!다))"),
        deleg_tok: PyRe::anchored(r"((?:대통령령|총리령|고시|훈령|예규|지침|[가-힣]*?(?:부령|조례|규칙)))(?:\z|[ \t]*(?:또는|및|이나|나|와|과|,|ㆍ|·)[ \t]*)"),
        deleg_notice: PyRe::new(r"(?:장관|처장|청장|위원장|위원회|원장|총장|도지사|시장|군수|구청장|교육감|(?:지방자치단체|중앙행정기관|관계[ \t]*행정기관|행정기관)의?[ \t]*장)(?:이|가)?[ \t]*정하여[ \t]*고시하는"),
        ratio: PyRe::new(r"(\d+(?:,\d{3})*)\s*분의\s*(\d+(?:,\d{3})*)\s*(이상|이하|미만|초과)?"),
        qty: PyRe::new(concat!(
            r"(\d+(?:,\d{3})*(?:\.\d+)?)",
            r"\s*(년|개월|월|주|일|시간|분|억\s*원|천만\s*원|백만\s*원|만\s*원|천\s*원|원|명|인|퍼센트|%)",
            r"\s*(이내|이상|이하|미만|(?:[을를]\s*)?초과|부터|까지|전까지)?"
        )),
        ratio2: PyRe::new(r"(\d+(?:,\d{3})*)\s*⁄\s*(\d+(?:,\d{3})*)\s*(이상|이하|미만|(?:[을를]\s*)?초과)?"),
        comp_ym: PyRe::new(r"(\d+)\s*년\s*(\d+)\s*개월"),
        comp_hm: PyRe::new(r"(\d+)\s*시간\s*(\d+)\s*분"),
        comp_krw: PyRe::new(r"(\d[\d,.]*(?:\s*(?:조|억|천만|백만|십만|만|천|백)\s*(?:\d[\d,.]*)?)+)\s*원"),
        comp_eok: PyRe::new(r"(\d+)\s*억\s*(\d+)\s*천만\s*원"),
        comp_man: PyRe::new(r"(\d+)\s*만\s*(\d+)\s*천\s*원"),
        date: PyRe::new(concat!(r"\d{4}\s*년(?:\s*\d{1,2}\s*월)?(?:\s*\d{1,2}\s*일)?|\d{1,2}\s*월\s*\d{1,2}\s*일|", r"\d{1,2}\s*월\s*(?:말일?|초|중|분)|(?:매년|매월|매분기)\s*\d{1,2}\s*(?:월|일)")),
        rate: PyRe::new(concat!(
            r"\d+\s*(?:(?:주일|주|일|개월|월|년)\s*(?:에|당|마다)?|시간\s*(?:에|당|마다))\s*[\d,.]+\s*(?:시간|분|일|회|명|원|만원)|",
            r"\d+\s*시간\s*[\d,.]+\s*(?:회|명|원|만원)"
        )),
        paren: PyRe::new(r"\([^()]*\)"),
        body: PyRe::new(r"([가-힣·ㆍ]{2,}(?:위원회|심의회|협의회|심의위원회|조정위원회))"),
        defin_qty: PyRe::new(concat!(r"(?:은|는)\s.*\d[\d,.]*\s*(?:년|개월|월|일|시간|분|명|인|원|퍼센트|%)\s*(?:이내|이하|이상|미만|초과)?\s*(?:으로|로)\s*한다$|", r"(?:은|는)\s.*\d[\d,.]*\s*(?:년|개월|월|일|시간|분|명|인|원)\s*(?:이내|이하|이상)?(?:으)?(?:로\s*)?(?:이다|한다)$")),
        nondef_qty: PyRe::new(r#"["“”]|다만|각각|마다|\d{4}\s*년\s*\d{1,2}\s*월|부터|까지|본다|경우|에\s*한정|외의|초과하는|이내의\s"#),
        bad_subj: PyRe::new(r"(?:해서|대해서|대하여|하려|끝나|있는|하는|되는|한|된|하여|에서|으로|로|에게|경우)$"),
        public_subj: PyRe::new(concat!(r"(?:장관|청장|처장|국장|과장|실장|기관의?장|기관|위원회|위원장|위원|의장|공무원|법관|판사|검사|장|대통령|국무총리|", r"정부|국가|지방자치단체|시ㆍ도지사|시·도지사|시장|군수|구청장|도지사|교육감|감사원|법원|사무처|사무국|본부|센터|공단|공사)$")),
        local_addr_official: PyRe::new(concat!(
            r"(?:장관|청장|처장|국장|과장|실장|기관의?장|기관|위원회|위원장|위원|의장|공무원|법관|판사|검사|대통령|국무총리|정부|국가|",
            r"지방자치단체|시ㆍ도지사|시·도지사|시장|군수|구청장|도지사|교육감|감사원|법원|사무처|사무국|본부|센터|공단|공사|",
            r"의원|간사|서기|출납원|출납공무원|관리관|운용관|보호관|감사관|징수관|분임관|담당자|근무자|당직사령|사령|공무관|운전원|지출원|",
            r"분과|협의회|협의체|자문단|심의회|회의|의회|재단|소송수행자|소송대리인|직원|인계자|인수자|권자|이사|감사|평가단|조사반|",
            r"[시군구도읍면동리])(?:등)?$"
        )),
        local_addr_benef: PyRe::new(concat!(
            r"(?:수탁자|수탁관리자|수탁기관|수탁법인|위탁받은자|대상자|보조사업자|받은자|받으려는자|받고자하는자|받는자|신청인|신청자|선정된자|합격한사람|",
            r"합격한자|대행업자|대행자|대행기관|금고|가맹점|대행점|입주자|입주기업|임차인|회원|참여자|수상자|장학생|수혜자|입소자|운영자|운영주체|",
            r"운영기관|계약상대자|사업시행자|허가를받은자|되려는자|되고자하는자)(?:등)?$"
        )),
        local_addr_resident: PyRe::new(concat!(
            r"(?:주민|시민|도민|군민|구민|누구든지|누구|국민|사람|소유자|점유자|사업자|사업주|영업자|이용자|사용자|운전자|관람자|방청인|보호자|",
            r"입장자|방문자|거주자|세대주|납세자|납세의무자|건축주|관리주체|배출자|흡연자|보행자|자)(?:등)?$"
        )),
        local_addr_ambig: PyRe::new(r"(?<!건축물)(?:관리자|책임자|대표자)(?:등)?$"),
        local_addr_thing: PyRe::new(r"(?:잔액|이자|기금|계획|장부|대책|회의록|사용료|수수료|의안|예산|재산|물품)(?:등)?$"),
        // 민간 주체·사설 시설 표지 (#587). `기업`·`회사`·`업체` 는 주어 끝에 올 때만 민간 표지로 본다:
        // `중소기업청장`·`중소벤처기업부장관` 처럼 기관 이름 안에 들어간 낱말까지 민간으로 보면
        // 행정 내부 주어가 `other` 로 떨어져 typing 오탐이 생긴다.
        local_addr_private: PyRe::new(r"민간|민영|사설|영리|협회|(?:업체|회사|기업|사업장|공장|주차장|작업장|영업장|판매장|매장|창고|전통시장|재래시장|상설시장|도매시장|소매시장|농수산물시장)$"),
        local_addr_sanctioned: PyRe::new(r"(?:처분|명령|통지|고지|부과)을받은"),
        local_addr_official_in: PyRe::new(r"위원|공무원|공무직|직원|위촉된|사무보조|인계|대리하는자|대리자|담당자|결재자|감사반|공용차량"),
        local_addr_benef_in: PyRe::new(r"받고자|받으려|받은|받는|신청|응시|위탁|수탁|하고자하는|하려는"),
        local_hortatory: PyRe::new(concat!(r"노력하여야|노력해야|힘써야|협조하여야|협조해야|협력하여야|협력해야|이바지하여야|참여하여야|", r"적극(?:적으로|적인)?\s|최대한")),
        local_ref_law: PyRe::anchored(r"^\s*(?:「(?P<n>[^」]+)」|(?:(?:같은|이)\s?)?(?:법|영)\s*(?:제|에)|(?:(?:같은|이)\s?(?:법\s*)?)?(?:시행\s?령|시행\s?규칙)\s*(?:제|에))"),
        local_ref_ord: PyRe::anchored(r"^\s*(?:조례|이\s?조례|같은\s?조례)\s*제"),
        local_strip: PyRe::new(r"[\s⟨⟩]"),
        local_quote: PyRe::new(r"「([^」]+)」"),
        anaph_cond: PyRe::anchored(r"^(?:이|그)\s*(?:경우|때)$"),
        para_cond: PyRe::anchored(r"^(?:(전)항|제(\d+)항)(?:의|에\s*따른)?\s*(?:경우|때)$"),
        each_item: PyRe::new(r"다음\s*각\s*호"),
        anaph: PyRe::anchored(r"^\s*(?:그|이)\s+(?!법|영|규칙|조례)"),
        kyungu_tail: PyRe::new(r"(?:경우|때)$"),
        imgi: PyRe::anchored(r"임기"),
        dl_before: PyRe::new(r"(?P<e1>[가-힣]{2,8}?)일\s*(?P<d>\d+)\s*일\s*전까지\s*(?P<e2>[가-힣]{2,8}?)(?:하여야|해야)(?:\s*한다)?"),
        dl_within: PyRe::new(r"(?P<e2>[가-힣]{2,8}?)(?:한|된)\s*날부터\s*(?P<d>\d+)\s*일\s*이내에\s*(?:[가-힣]{1,8}\s*){0,3}?(?P<e1>[가-힣]{2,8}?)(?:하여야|해야)(?:\s*한다)?"),
        dl_after: PyRe::new(r"(?P<e1>[가-힣]{2,8}?)일부터\s*(?P<d>\d+)\s*일\s*이상\s*경과한\s*(?:후|날)[에는]*\s*(?:[가-힣]{1,8}\s*){0,3}?(?P<e2>[가-힣]{2,8}?)(?:(?:하여야|해야)(?:\s*한다)?|할\s*수)"),
        scope: PyRe::new(r"이\s*(법|영|규칙|조례|조|항|장|절)에서"),
        def_inline_scope: PyRe::anchored(r"^\s*(?:\d+\.\s*)?(?:이|같은)\s*(법|영|규칙|조례|조|항|장|절)에서"),
        label_subj: PyRe::anchored(r"^(제\d+조(?:의\d+)?제\d+호)에따른(?:자|것|사람)$"),
        basis_ref: PyRe::anchored(r"^(?:「|법\s*제|영\s*제|같은\s?법)"),
        rel_basis_ref: PyRe::anchored(r"^(?:「|(?:같은\s*)?(?:법|영|시행령|규칙|시행규칙|조례)\s*제|같은\s?(?:법|영|시행령|규칙|시행규칙|조례))"),
        term_word: PyRe::new(r"용어|정의|뜻(?!밖)"),
        def_qt: PyRe::anchored(r#"^\s*(?:\d+\.\s*)?(?:(?:이|같은)\s*(?:법|영|규칙|조례|편|장|절|관|조|항)(?:\s*(?:및|과|와)\s*(?:이|같은)?\s*(?:법|영|규칙|조례|편|장|절|관|조|항))?\s*에서\s*(?:사용하는\s*)?)?["“]([^"”]{1,60})["”]"#),
        def_body_strip: PyRe::new(r#"[\s"'“”]"#),
        def_multi: PyRe::new(r#"["“][^"”]{1,60}["”]\s*(?:\([^)]*\)\s*)?(?:이)?(?:란|라\s*함은)"#),
        def_recite: PyRe::full(concat!(r"(?:「[^」]{1,80}」)?(?:같은법|이법|법|이영|영|이규칙|규칙)?(?:제\d+조(?:의\d+)?(?:제\d+항)?(?:제\d+호(?:의\d+)?)?(?:[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목)?)+", r"(?:에따른|에서정한|에서정하는|의)(?P<t>.+)")),
        next_items: PyRe::new(r"다음\s?각\s?(?:호|목)"),
        qqual_num: PyRe::new(r"\d[\d,.]*\s*[가-힣%]{0,2}"),
        qsubj_word: PyRe::new(r"위원|임기|정원|의장"),
        skip_title: PyRe::new(r"^\s*(?:목적|정의|시행일|적용\s*범위)\s*$"),
    })
}

/// `defin_qty` 판정 (#910).
///
/// 패턴이 끝에 `$` 를 쓰는데 텍스트가 줄바꿈으로 끝나면 `pyre` 가 `(?=\n?\z)` 앞보기 판(역추적 엔진)을
/// 고른다. 이 패턴은 `(?:은|는)\s.*\d…` 처럼 겹친 반복이라 긴 숫자 줄에서 이차로 늦어졌다.
/// 마지막 글자가 `한다`/`이다` 라서 `$` 는 끝 또는 마지막 줄바꿈 바로 앞에서만 맞을 수 있으므로,
/// 끝 줄바꿈 하나를 떼고 선형 엔진(`\z` 판)으로 보는 것과 결과가 같다.
pub fn is_defin_qty(text: &str) -> bool {
    let t = text.strip_suffix('\n').unwrap_or(text);
    rx().defin_qty.is_match_plain(t)
}

/// `unref(s, refs)`: ⟦Rn⟧ → 공백을 지운 인용문
pub fn unref(s_: &str, refs: &[&str]) -> String {
    if s_.is_empty() {
        return String::new();
    }
    if !s_.contains('⟦') {
        return s_.to_string();
    }
    rx().unref.sub_with(s_, |m| {
        let g = m.get(1).unwrap().as_str();
        match py_int_small(g) {
            Some(n) if n >= 0 && (n as usize) < refs.len() => norm(refs[n as usize]),
            _ => m.get(0).unwrap().as_str().to_string(),
        }
    })
}

pub fn norm_np(x: &str) -> String {
    if x.is_empty() {
        return String::new();
    }
    let t: String = x
        .chars()
        .filter(|c| !matches!(c, '(' | ')' | '[' | ']'))
        .collect();
    let t = rx().norm_np_det.sub(&t, "");
    norm(&t)
}

pub fn canon(x: &str) -> String {
    let mut x = norm(x);
    let mut stripped = false;
    loop {
        let y = rx().canon_tail.sub(&x, "");
        // 명사 끝 글자(제한·법인·국가·회의·유지·화면의 한·인·가·이·지·면)를
        // 어미로 오인해 떼면 한 글자 원자로 접혀 서로 다른 조건이 충돌한다 (#22 잔여).
        // 줄기가 두 글자 미만이 되는 제거는 하지 않는다.
        if y == x || y.chars().count() < 2 {
            return x;
        }
        // 어미를 한 번 뗀 뒤에는 한 글자 꼬리를 연쇄로 떼지 않는다:
        // 제한된→제한, 법인인→법인, 신청인인→신청인에서 멈춘다.
        // 공개하지는처럼 조사 뒤에 오는 두 글자 어미(하지·하는 등)는 계속 뗀다.
        if stripped && x.chars().count() - y.chars().count() < 2 {
            return x;
        }
        stripped = true;
        x = y;
    }
}

pub fn sort_conj(t: String) -> String {
    for (op, other) in [("및", "또는"), ("또는", "및")] {
        if t.contains(op) && !t.contains(other) {
            let mut parts: Vec<&str> = t.split(op).filter(|x| !x.is_empty()).collect();
            if parts.len() > 1 {
                parts.sort();
                return format!("{op}({})", parts.join(","));
            }
        }
    }
    t
}

pub fn cond_atom(c: &str) -> (String, bool) {
    let c = split_ws(c).join(" ");
    if let Some(m) = rx().neg.captures(&c) {
        let st = m.get(0).unwrap().start();
        return (sort_conj(canon(&c[..st])), true);
    }
    let c2 = rx().cond_tail.sub(&c, "");
    (sort_conj(canon(&c2)), false)
}

const FAULT_CONJ: &[&str] = &["또는", "및", "나", "이나", "혹은", "그리고", "와", "과"];

fn fault_party(who: &str) -> &'static [&'static str] {
    match who {
        "당사자쌍방" | "쌍방" => &["채권자", "채무자"],
        "채권자" => &["채권자"],
        "채무자" => &["채무자"],
        _ => &[],
    }
}

pub fn cond_lits(c: &str) -> R<Vec<(String, bool)>> {
    // 빠른 거르기: 식이 맞으려면 "책임" 이 있어야 한다 (뒤보기 식은 되짚기 엔진이라 느리다)
    let m = if c.contains("책임") {
        rx().fault.captures(c)
    } else {
        None
    };
    let Some(m) = m else {
        return Ok(vec![cond_atom(c)]);
    };
    let m0 = m.get(0).unwrap();
    let prev = split_ws(&c[..m0.start()]);
    if let Some(last) = prev.last() {
        if FAULT_CONJ.contains(last) || !rx().fault_prev_ok.is_match(last) {
            return Ok(vec![cond_atom(c)]);
        }
    }
    let who = norm(m.get(1).unwrap().as_str());
    let pol = m.get(2).unwrap().as_str();
    let party = fault_party(&who);
    if party.is_empty() {
        return Err(format!("KeyError: '{who}'"));
    }
    if pol == "있는" && party.len() > 1 {
        return Ok(vec![cond_atom(c)]);
    }
    let rest = cond_atom(&format!("{}{}", &c[..m0.start()], &c[m0.end()..]));
    let mut lits: Vec<(String, bool)> = party
        .iter()
        .map(|p| (format!("책임:{p}"), pol == "없는"))
        .collect();
    if !rest.0.is_empty() {
        lits.push(rest);
    }
    Ok(lits)
}

pub fn lemma(v: &str) -> String {
    let out = rx().lemma_tail.sub(v, "");
    // `한다`·`된다` 단독 입력은 줄기가 빈 글이 된다: family_key 와 같이 원형을 둔다 (#22 리뷰).
    if out.is_empty() {
        v.to_string()
    } else {
        out
    }
}

pub fn exc_atom(e: &str, refs: &[&str]) -> String {
    let s0 = rx().ws_run.sub(e, " ");
    let s_ = unref(strip(&s0), refs);
    let stem0 = rx().exc_tail.sub(&s_, "");
    let stem = strip(&stem0);
    let a = cond_atom(stem).0;
    if !a.is_empty() {
        a
    } else {
        canon(&s_)
    }
}

fn has_post_particle_boundary(r: &str) -> bool {
    r.is_empty()
        || r.starts_with(char::is_whitespace)
        || r.starts_with([',', '(', ')', '[', ']', '「', '」', '『', '』'])
}

fn strip_prohib_head(a: &str) -> Option<&str> {
    if let Some(after_noun) = a.strip_prefix('것') {
        for p in [
            "만을",
            "만은",
            "만이",
            "만도",
            "까지는",
            "까지도",
            "까지를",
            "까지",
            "조차도",
            "조차를",
            "조차는",
            "조차",
            "마저도",
            "마저는",
            "마저를",
            "마저",
            "만",
            "을",
            "은",
            "이",
            "도",
        ] {
            if let Some(r) = after_noun.strip_prefix(p) {
                if has_post_particle_boundary(r) {
                    return Some(r);
                }
            }
        }
    } else if let Some(after_noun) = a.strip_prefix('바') {
        for p in [
            "만을",
            "만은",
            "만이",
            "만도",
            "까지는",
            "까지도",
            "까지를",
            "까지",
            "조차도",
            "조차를",
            "조차는",
            "조차",
            "마저도",
            "마저는",
            "마저를",
            "마저",
            "만",
            "를",
            "는",
            "가",
            "도",
        ] {
            if let Some(r) = after_noun.strip_prefix(p) {
                if has_post_particle_boundary(r) {
                    return Some(r);
                }
            }
        }
    }
    None
}

/// 닫힌 10종 정규 불허 용언 집합(INV-03/INV-10): 명사화 금지구 서술어(`금지하는 것은 승인될 수 없다`),
/// 직접 불허(`조례로 정하는 것을 승인할 수 없다`), 긍정 연결 개재 가드(`승인하되`)에 같은 집합을 대칭 적용한다 (#93 validNB r6/r7).
/// - 포함(10종): 양방향 극성 대칭이 성립하는 법령·판례 위임 가부 용언(`허용`·`인정`·`용납`·`묵인`·`용인`·`정당화`·`승인`·`허가`·`묵과`·`수용`).
/// - 명시적 범위 제외(scoped out): `간과`·`방치`(직접형 `간과/방치할 수 없다`가 무시·방임 금지 = 참작·집행 의무로 극성 역전),
///   `동의`(여격 `~에 동의하다`·절차 요건·피동 비문), `용서`(비법령 수사 어휘) 및 그 밖의 비대칭 동사.
const DISALLOWANCE_VERBS: [&str; 10] = [
    "허용",
    "인정",
    "용납",
    "묵인",
    "용인",
    "정당화",
    "승인",
    "허가",
    "묵과",
    "수용",
];

fn starts_with_neg_an(s: &str) -> bool {
    s.starts_with("아니")
        || s.starts_with("안 ")
        || s.starts_with("안\t")
        || s.starts_with("안된")
        || s.starts_with("안되")
        || s.starts_with("안됨")
}

fn is_eop_neg2(after_eop: &str) -> bool {
    // 불가능형(`…수 없`) 뒤 2차 부정(삼중부정): `없는 것은 아니다`, `없어서는 아니 된다`,
    // `없지는/없지도/없지 아니하다·않다` 등 불가능 자체를 부정하면 극성이 뒤집힌다 (#93 validNB r6).
    [
        "는 것은",
        "는 것도",
        "는 것이",
        "는 바는",
        "는 바가",
        "어서는",
        "어서도",
        "으면",
        "고는",
        "지는",
        "지도",
        "지",
    ]
    .iter()
    .any(|k| {
        after_eop.strip_prefix(k).is_some_and(|r| {
            let r = r.trim_start();
            starts_with_neg_an(r) || r.starts_with('않')
        })
    })
}

fn is_neg2_after_stem(s: &str) -> bool {
    // 1차 부정 어간(`아니`/`않`/`못`) 직후에 결합하는 2차 부정(삼중부정 = 금지 의무/허용):
    // `금지하지/되지 아니할 수 없다`, `금지하지 아니하여서는 아니 된다`, `금지하지 않으면 아니 된다`,
    // `금지하지 못하는 것은 아니다` 등 (#93 validNB-1/2).
    let s = s.trim_start();
    if [
        "할 수 없",
        "할수 없",
        "할 수는 없",
        "할수는 없",
        "할 수도 없",
        "할수도 없",
        "할 수밖에 없",
        "할수밖에 없",
        "을 수 없",
        "을수 없",
        "을 수는 없",
        "을수는 없",
        "을 수도 없",
        "을수도 없",
        "을 수밖에 없",
        "을수밖에 없",
        "하는 것은 허용되지",
        "하는 것은 허용하지",
        "는 것은 허용되지",
        "는 것은 허용하지",
    ]
    .iter()
    .any(|p| s.starts_with(p))
    {
        return true;
    }
    for prefix in [
        "하여서는",
        "하여서도",
        "해서는",
        "해서도",
        "아서는",
        "아서도",
        "어서는",
        "어서도",
        "하면",
        "으면",
        "하고는",
        "하고서는",
        "고는",
        "고서는",
        "하는 것은",
        "하는 것도",
        "하는 것이",
        "하는 바는",
        "하는 바가",
        "는 것은",
        "는 것도",
        "는 것이",
        "는 바는",
        "는 바가",
        "한 것은",
        "한 것도",
        "한 것이",
        "은 것은",
        "은 것도",
        "은 것이",
    ] {
        if let Some(r) = s.strip_prefix(prefix) {
            let r = r.trim_start();
            if starts_with_neg_an(r) || r.starts_with('못') {
                return true;
            }
        }
    }
    false
}

fn is_double_neg_prohib(tail: &str) -> bool {
    // 1) 금지행위·금지사항 등 명사 합성어는 위임 금지 서술어가 아니다.
    if ["금지행위", "금지사항", "금지대상", "금지규정"]
        .iter()
        .any(|w| tail.starts_with(w))
    {
        return true;
    }
    // 2) 어간 부정(`금지하지/금지되지/금지시키지/금지치` + 보조사 `는/도` + `아니/않/못`), 단 2차 부정(삼중부정) 결합 시 제외.
    for stem in ["금지하지", "금지되지", "금지시키지", "금지치"] {
        if let Some(after_ji) = tail.strip_prefix(stem) {
            let after_aux = after_ji
                .strip_prefix('는')
                .or_else(|| after_ji.strip_prefix('도'))
                .unwrap_or(after_ji)
                .trim_start();
            for neg1 in ["아니", "않", "못"] {
                if let Some(after_neg1) = after_aux.strip_prefix(neg1) {
                    return !is_neg2_after_stem(after_neg1);
                }
            }
        }
    }
    // 3) 불가능형(`금지할/금지될/금지시킬 수(는/도) 없다`), 단 `밖에 없다` 필연형 및 뒤이은 2차 부정(`없는 것은 아니다` 등) 제외.
    for p in [
        "금지할 수 없",
        "금지할수 없",
        "금지할 수는 없",
        "금지할수는 없",
        "금지할 수도 없",
        "금지할수도 없",
        "금지될 수 없",
        "금지될수 없",
        "금지될 수는 없",
        "금지될수는 없",
        "금지될 수도 없",
        "금지될수도 없",
        "금지시킬 수 없",
        "금지시킬수 없",
        "금지시킬 수는 없",
        "금지시킬수는 없",
        "금지시킬 수도 없",
        "금지시킬수도 없",
    ] {
        if let Some(after_eop) = tail.strip_prefix(p) {
            return !is_eop_neg2(after_eop);
        }
    }
    // 4) 당위적 금지 부정(`금지해서는/하여서는/되어서는/돼서는/시켜서는 아니/안 된다`), 단 `아니 되는 것은 아니다` 제외.
    for p in [
        "금지해서는",
        "금지해서도",
        "금지하여서는",
        "금지하여서도",
        "금지되어서는",
        "금지되어서도",
        "금지돼서는",
        "금지돼서도",
        "금지시켜서는",
        "금지시켜서도",
    ] {
        if let Some(r) = tail.strip_prefix(p) {
            let r = r.trim_start();
            if starts_with_neg_an(r) {
                let neg2 = ["되는 것은", "되는 것도", "되는 것이", "된 것은"]
                    .iter()
                    .any(|k| {
                        r.find(k)
                            .is_some_and(|i| starts_with_neg_an(r[i + k.len()..].trim_start()))
                    });
                return !neg2;
            }
        }
    }
    // 5) 명사화 금지구(`금지하는/되는/한/된/할/될 + 것/바/일/경우/행위/조치/규정/조항 + 조사`) 뒤 부정·불허 서술어:
    //    `금지하는 것은 아니다`, `금지하는 일은 없다`, `금지하는 경우는 없다`, `금지하는 것은 허용되지 아니한다`,
    //    `금지하는 것은 허용할 수 없다`, `금지하는 행위는 허용되지 아니한다` 등 (#93 validNB-1).
    for vmod in [
        "금지하는",
        "금지되는",
        "금지한",
        "금지된",
        "금지할",
        "금지될",
    ] {
        if let Some(after_mod) = tail.strip_prefix(vmod) {
            let after_mod = after_mod.trim_start();
            for noun in [
                "사례", "경우", "이유", "필요", "근거", "여지", "행위", "조치", "처분", "규정",
                "조항", "것", "바", "일", "예",
            ] {
                if let Some(after_noun) = after_mod.strip_prefix(noun) {
                    for part in [
                        "만은",
                        "만을",
                        "만이",
                        "만도",
                        "까지는",
                        "까지도",
                        "은",
                        "는",
                        "이",
                        "가",
                        "을",
                        "를",
                        "도",
                    ] {
                        if let Some(after_part) = after_noun.strip_prefix(part) {
                            if after_part.starts_with(char::is_whitespace)
                                && is_negated_nominal_prohib_pred(after_part)
                            {
                                return true;
                            }
                        }
                    }
                }
            }
        }
    }
    // 6) `금지하는 규정(조항)은/을 … 두지 아니한다·둘 수 없다`: 주어 개재 시에도 금지 규정 부재 이중부정을 보존(삼중부정 제외).
    if (tail.starts_with("금지하는 규정") || tail.starts_with("금지하는 조항"))
        && !tail.contains("것은 아니")
        && !tail.contains("것도 아니")
        && !tail.contains("것이 아니")
        && [
            "두지 아니",
            "두지 않",
            "두지는 아니",
            "두지는 않",
            "두지도 아니",
            "두지도 않",
            "둘 수 없",
            "둘수 없",
            "둘 수는 없",
            "둘수는 없",
            "둘 수도 없",
            "두지 못",
            "두지는 못",
            "두어서는 아니",
            "두어서는 안 ",
            "두어서는 안된",
        ]
        .iter()
        .any(|w| tail.contains(w))
        && ![
            "두지 아니할 수 없",
            "두지 않을 수 없",
            "두지 아니하여서는",
            "두지 않으면",
        ]
        .iter()
        .any(|w| tail.contains(w))
    {
        return true;
    }
    false
}

/// 극성을 바꾸지 않는 부정·강조 부사(계사 부정 앞 개재 포함, #94 r18·r19·r20).
/// `strip_neg_adverbs` 와 `is_negation_claim_rejected` 의 삼중부정 정규화(`triple_seg`)가 이 집합을 공유한다.
/// r19 추가: `도무지`(muse validNB-2), `쉽사리`·`흔쾌히`·`기꺼이`(muse validNB-1), 계사 부사 9종
/// `실제로`·`명백히`·`명백하게`·`분명히`·`분명하게`·`확실히`·`틀림없이`·`실질적으로`·`엄연히`(gemini validNB-2),
/// `좀처럼`·`가볍게`·`단순히`(fnhid validNB-2).
/// r20 추가: 재인용 반박 앞 부사 `선선히`·`전적으로`·`온전히`·`거리낌 없이`(muse validNB-1), 계사 부정 부사
/// `추호도`·`조금도`(muse validNB-2), 논항과 반박 술어 사이 조사 종결 부사 `아무래도`·`실은`·`결국은`(muse validNB-5).
const NEG_POLARITY_ADVERBS: &[&str] = &[
    "어떠한 경우에도",
    "어떤 경우에도",
    "어느 경우에도",
    "어떠한 사유로도",
    "어떠한 이유로도",
    "원칙적으로는",
    "원칙적으로",
    "원칙상",
    "결코",
    "결단코",
    "절대로",
    "절대",
    "일절",
    "일체",
    "도저히",
    "도무지",
    "선뜻",
    "차마",
    "쉽게",
    "쉽사리",
    "흔쾌히",
    "기꺼이",
    "좀처럼",
    "가볍게",
    "단순히",
    "전혀",
    "별도로",
    "따로",
    "더 이상",
    "더이상",
    "더는",
    "아직",
    "본래",
    "원래",
    "사실상",
    "사실은",
    "실상",
    "함부로",
    "실제로",
    "명백히",
    "명백하게",
    "분명히",
    "분명하게",
    "확실히",
    "틀림없이",
    "실질적으로",
    "엄연히",
    "선선히",
    "전적으로",
    "온전히",
    "거리낌 없이",
    "추호도",
    "조금도",
    "아무래도",
    "실은",
    "결국은",
    "결국",
    "아예",
    "오히려",
    "끝내",
    "차라리",
    "어차피",
    "아무튼",
    "어쨌든",
    "설령",
    "비록",
    "정녕",
    "기어이",
    "마침내",
    "도리어",
    "과연",
    "설마",
    "혹시",
    "아마",
    "아마도",
    "여전히",
    "한때",
    "내내",
    "갈수록",
    "점차",
];

/// 목록에 없어도 형태상 부사 어절이면 극성을 바꾸지 않는다 (#94 r20 validNB-1/2/5).
/// `-히`·`-게`·`-적으로` 종결(여격 제외). `-없이` 종결은 반박 논항 스캔(`is_adverbial_token`)에서 `없이`를
/// 부사로 건너뛰면 목적어(`필요도 없이`)의 어절이 논항으로 오인되므로 부사 제거(`strip_neg_adverbs`)에서만 본다.
fn is_adverb_shaped(tok: &str) -> bool {
    if ["에게", "에게서", "한테", "한테서"]
        .iter()
        .any(|e| tok.ends_with(e))
    {
        return false;
    }
    tok.chars().count() >= 2
        && (tok.ends_with("히") || tok.ends_with("게") || tok.ends_with("적으로"))
}

fn strip_neg_adverbs(mut pred: &str) -> &str {
    loop {
        let trimmed = pred.trim_start();
        let mut stripped = None;
        for &adv in NEG_POLARITY_ADVERBS {
            if let Some(r) = trimmed.strip_prefix(adv) {
                if r.starts_with(char::is_whitespace) {
                    stripped = Some(r);
                    break;
                }
            }
        }
        if stripped.is_none() {
            // 목록 밖이라도 형태상 부사 어절(`선선히`·`온전히`·`전적으로`·`거침없이` …)은 건너뛴다.
            if let Some(tok) = trimmed.split_whitespace().next() {
                let r = &trimmed[tok.len()..];
                if r.starts_with(char::is_whitespace)
                    && (is_adverb_shaped(tok) || tok.ends_with("없이"))
                {
                    stripped = Some(r);
                }
            }
            // `주저 없이`·`망설임 없이`처럼 `X 없이` 부사구도 건너뛴다 (`수 없이`·`것 없이` 제외).
            if stripped.is_none() {
                let mut it = trimmed.split_whitespace();
                if let (Some(a), Some(b)) = (it.next(), it.next()) {
                    if !matches!(a, "수" | "것") && b.starts_with("없이") {
                        let after_b = trimmed[a.len()..].trim_start();
                        let r = &after_b[b.len()..];
                        if r.starts_with(char::is_whitespace) {
                            stripped = Some(r);
                        }
                    }
                }
            }
        }
        match stripped {
            Some(r) => pred = r,
            None => return trimmed,
        }
    }
}

/// 스코프 전체에서 극성을 바꾸지 않는 부사 어절·부사구(`어떤 경우에도`·`거리낌 없이`·형태상 부사
/// `완전히`·`절대적으로`)를 모두 걷어낸 정규화 문자열을 돌려준다 (#94 r21 validNB-2).
/// `strip_neg_adverbs` 와 같은 판정을 문자열 앞에서부터 반복 적용한다.
fn strip_neg_adverbs_all(s: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut rest = s.trim_start();
    while !rest.is_empty() {
        let next = strip_neg_adverbs(rest);
        if next.len() < rest.len() {
            rest = next;
            continue;
        }
        let tok = rest.split_whitespace().next().unwrap_or("");
        if tok.is_empty() {
            break;
        }
        kept.push(tok);
        rest = rest[tok.len()..].trim_start();
    }
    kept.join(" ")
}

fn is_anira_litotes(after_anira: &str) -> bool {
    // `아니라 할 수 없다`·`아니라 볼 수 없다`·`아니라 보기 어렵다`·`아니라 단정할 수 없다`·`아니라 하기 어렵다` 등
    // 판단·인용 용언의 정확한 활용형 + 부정/곤란 결합(곡언법 이중부정 = 위임 긍정)만 양성으로 보존하고,
    // `아니라 할지라도`·`아니라 할 것이다`·`아니라 보건복지부령으로 정할 수 없다` 등은 계사 부정으로 유지한다 (#93 r9).
    let s = strip_neg_adverbs(after_anira);
    for lstem in [
        "단정할",
        "단정지을",
        "해석할",
        "판단할",
        "인정할",
        "받아들일",
        "받아들여질",
        "부정할",
        "부인할",
        "수긍할",
        "동의할",
        "납득할",
        "수용할",
        "간주할",
        "취급할",
        "평가할",
        "치부할",
        "주장할",
        "말할",
        "여길",
        "할",
        "볼",
    ] {
        if let Some(r) = s.strip_prefix(lstem) {
            if r.starts_with(char::is_whitespace) || r.starts_with("수") {
                let tail = strip_neg_adverbs(r);
                if [
                    "수 없",
                    "수없",
                    "수는 없",
                    "수는없",
                    "수도 없",
                    "수도없",
                    "것은 아니",
                    "것도 아니",
                    "것이 아니",
                    "바는 아니",
                    "바 아니",
                ]
                .iter()
                .any(|neg| tail.starts_with(neg))
                {
                    return true;
                }
            }
        }
    }
    for gstem in [
        "단정하기",
        "단정짓기",
        "해석하기",
        "판단하기",
        "인정하기",
        "받아들이기",
        "받아들여지기",
        "부정하기",
        "부인하기",
        "수긍하기",
        "동의하기",
        "납득하기",
        "수용하기",
        "간주하기",
        "취급하기",
        "평가하기",
        "치부하기",
        "주장하기",
        "말하기",
        "여기기",
        "하기",
        "보기",
    ] {
        if let Some(r) = s.strip_prefix(gstem) {
            for part in ["가", "는", "도", "란", "에는", ""] {
                if let Some(after_p) = r.strip_prefix(part) {
                    if after_p.starts_with(char::is_whitespace) {
                        let tail = strip_neg_adverbs(after_p);
                        if ["어렵", "어려우", "곤란", "힘들", "쉽지 아니", "쉽지 않"]
                            .iter()
                            .any(|neg| tail.starts_with(neg))
                        {
                            return true;
                        }
                    }
                }
            }
        }
    }
    for jstem in [
        "단정하지",
        "해석하지",
        "판단하지",
        "인정하지",
        "하지",
        "보지",
    ] {
        if let Some(r) = s.strip_prefix(jstem) {
            for part in ["는", "도", ""] {
                if let Some(after_p) = r.strip_prefix(part) {
                    if after_p.starts_with(char::is_whitespace) {
                        let tail = strip_neg_adverbs(after_p);
                        if ["아니할 수 없", "아니할수 없", "않을 수 없", "않을수 없"]
                            .iter()
                            .any(|neg| tail.starts_with(neg))
                        {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn is_contrastive_source_after_anin(after_anin: &str) -> bool {
    // 관형형 `아닌`이 위임 자체를 부정하는 법원(法源) 대체 구문(`조례로 정하는 것이 아닌 대통령령으로 정하는 사항`,
    // `사항이 아닌 법률로 정하는 사항`, `것이 아닌 관계 법령/이 법/시행령에서…`)인지, 위임을 전제한 여집합 예외 위임
    // (`경우가 아닌 경우`, `사항이 아닌 경미한 사항`, `것이 아닌 다른 용도`)인지 구분한다 (#93 BLK-3 r9).
    let mut s = strip_neg_adverbs(after_anin);
    if s.is_empty() {
        return false;
    }
    if rx()
        .deleg
        .captures(s)
        .is_some_and(|c| c.get(0).unwrap().start() == 0)
        || rx()
            .deleg_notice
            .captures(s)
            .is_some_and(|c| c.get(0).unwrap().start() == 0)
    {
        return true;
    }
    for det in [
        "관계",
        "상위",
        "하위",
        "개별",
        "해당",
        "당해",
        "다른",
        "별도의",
        "별도",
        "관련",
        "현행",
        "국가",
        "같은",
        "이",
    ] {
        if let Some(r) = s.strip_prefix(det) {
            if r.starts_with(char::is_whitespace) {
                s = r.trim_start();
                break;
            }
        }
    }
    if let Some(inner) = s.strip_prefix('「') {
        if let Some(i) = inner.find('」') {
            let rq = inner[i + '」'.len_utf8()..].trim_start();
            if [
                "으로써",
                "으로",
                "로써",
                "로",
                "에서",
                "에",
                "이",
                "가",
                "만",
                "제",
                "시행령",
                "시행규칙",
            ]
            .iter()
            .any(|p| rq.starts_with(p))
            {
                return true;
            }
        }
    }
    let mut toks = s.split_whitespace();
    let first_tok = toks.next().unwrap_or("");
    let second_tok = toks.next().unwrap_or("");
    if (first_tok == "법" || first_tok == "영") && second_tok.starts_with('제') {
        return true;
    }
    if [
        "법으로",
        "법으로써",
        "법으로만",
        "법에서",
        "법에서는",
        "법에서만",
        "법에",
        "법이",
        "영으로",
        "영으로써",
        "영으로만",
        "영에서",
        "영에서는",
        "영에서만",
        "영에",
    ]
    .contains(&first_tok)
    {
        return true;
    }
    for src in [
        "헌법",
        "법률",
        "법령",
        "조약",
        "상위법령",
        "상위법",
        "자치법규",
        "법규명령",
        "행정법규",
        "대통령령",
        "총리령",
        "부령",
        "시행령",
        "조례",
        "규칙",
        "고시",
        "훈령",
        "예규",
        "지침",
    ] {
        if first_tok == src {
            return true;
        }
        for p in [
            "으로써",
            "으로만",
            "으로",
            "로써",
            "로만",
            "로",
            "에서만",
            "에서는",
            "에서",
            "에",
            "이",
            "가",
            "만",
        ] {
            let pat = format!("{src}{p}");
            if first_tok.ends_with(&pat) {
                return true;
            }
        }
    }
    false
}

/// 단음절 `'고'`로 끝나지만 절 연결어미가 아닌 토큰인가 (#94 validNB-1 r12):
/// 인용 종결(`-다고`/`-라고`/`-냐고`/`-자고`), 한자어 법률 명사(`신고`·`공고`·`원고`·`피고` 등)·
/// 보조용언(`두고`·`가지고`·`삼고`)을 대등 절 경계로 오절단하지 않고, 2음절 어절은 1음절 용언 어간 결합
/// (`있고`·`없고`·`맞고`·`옳고`·`같고`·`않고` 등)만 절 경계로 인정한다.
fn is_non_clausal_go_token(bare: &str) -> bool {
    if bare.ends_with("다고")
        || bare.ends_with("라고")
        || bare.ends_with("냐고")
        || bare.ends_with("자고")
    {
        return true;
    }
    if [
        "가지고",
        "놔두고",
        "나두고",
        "신고",
        "공고",
        "보고",
        "권고",
        "경고",
        "최고",
        "비고",
        "참고",
        "원고",
        "피고",
        "항고",
        "상고",
        "통고",
        "예고",
    ]
    .iter()
    .any(|w| bare.ends_with(w))
    {
        return true;
    }
    if bare.chars().count() <= 2 {
        return !matches!(
            bare,
            "있고"
                | "없고"
                | "맞고"
                | "옳고"
                | "같고"
                | "않고"
                | "크고"
                | "작고"
                | "적고"
                | "많고"
                | "높고"
                | "낮고"
        );
    }
    false
}

/// 지시 관형어·지시 대명사: 앞 주장을 다시 가리키는 같은 주장의 수식 표현 (#94 r15~r20).
/// r19 추가: `동일한`·`동일`·`기존`·`기존의`·`전술한`·`종전`·`종전의`(muse validNB-6)와
/// 구어 축약 지시 관형사 `그런`·`이런`·`저런`·`저러한`(gemini validNB-3, fnhid validNB-4).
/// r20 추가: `당초`·`당초의`·`원래`·`원래의`(muse validNB-7 `당초의 주장은`·`원래의 주장 역시`).
const ANAPHORIC: &[&str] = &[
    "그",
    "이",
    "저",
    "해당",
    "위",
    "본",
    "같은",
    "동",
    "앞",
    "앞의",
    "전",
    "그러한",
    "이러한",
    "그런",
    "이런",
    "저런",
    "저러한",
    "상기",
    "앞선",
    "이전",
    "이전의",
    "전체",
    "동일한",
    "동일",
    "기존",
    "기존의",
    "전술한",
    "상술한",
    "종전",
    "종전의",
    "당초",
    "당초의",
    "원래",
    "원래의",
];

const ANAPHORIC_PRON: &[&str] = &[
    "이는",
    "그는",
    "이것은",
    "그것은",
    "이것도",
    "그것도",
    "이를",
    "그를",
];

fn is_anaphoric_word(t: &str) -> bool {
    ANAPHORIC.contains(&t) || ANAPHORIC_PRON.contains(&t)
}

/// 반박 술어 어절(`받아들일 수 없다`·`인정할 수 없다`·`타당하지 않다` …)인가 (#94 r19).
fn is_rejection_predicate_token(tok: &str) -> bool {
    [
        "받아들일",
        "받아들이",
        "받아들여",
        "인정할",
        "인정하",
        "인정되",
        "부정할",
        "부정하",
        "부정되",
        "부인할",
        "부인하",
        "부인되",
        "단정할",
        "단정하",
        "동의할",
        "동의하",
        "수긍할",
        "수긍하",
        "수긍되",
        "납득할",
        "납득하",
        "납득되",
        "수용할",
        "수용하",
        "수용되",
        "타당하지",
        "옳지",
        "성립하지",
        "성립되",
        "분명하지",
        "명백하지",
        "확실하지",
    ]
    .iter()
    .any(|s| tok.starts_with(s))
}

/// 반박 술어와 논항 사이에 개재할 수 있는 부사 어절인가 (#94 r19).
fn is_adverbial_token(tok: &str) -> bool {
    if ["에게", "에게서", "한테", "한테서"]
        .iter()
        .any(|e| tok.ends_with(e))
    {
        return false;
    }
    NEG_POLARITY_ADVERBS.contains(&tok) || is_adverb_shaped(tok)
}

/// 명사술어형 반박의 논항 명사(`근거`·`이유`·`타당성`·`사실`)인가 (#94 r21 validNB-3).
/// 복합 보조사(`조차도`·`조차는`·`마저도`·`마저는`·`까지도`·`까지는`·`만은`·`만도`)도 함께 벗긴다
/// (#94 r22 gemini validNB-2).
fn noun_rejection_subject(tok: &str) -> Option<&str> {
    const NOUNS: &[&str] = &["근거", "이유", "타당성", "사실"];
    if NOUNS.contains(&tok) {
        return Some(tok);
    }
    for n in NOUNS {
        for p in [
            "조차도",
            "조차는",
            "조차",
            "마저도",
            "마저는",
            "마저",
            "까지도",
            "까지는",
            "까지",
            "만은",
            "만도",
            "만",
            "가",
            "이",
            "은",
            "는",
            "도",
        ] {
            if tok.strip_suffix(p) == Some(*n) {
                return Some(*n);
            }
        }
    }
    None
}

/// 명사술어형 반박 술어(`없…`·`아니…`) 자체가 2차 부정으로 다시 부정되는가 (#94 r22 gemini validNB-1).
/// `근거가 없지 않다`·`이유가 없지는 아니하다`·`근거가 없는 것은 아니다`·`타당성이 없는 바는 아니다`·
/// `사실이 아닌 것은 아니다`·`근거가 없다는 것은 아니다`처럼 "반박이 없다"를 다시 부정하면 극성이
/// 뒤집혀 명사술어형 반박이 아니다. `triple_seg` 와 같은 부사·보조사·존댓말 정규화를 거쳐 대조한다.
fn noun_predicate_rejection_negated(tail: &str) -> bool {
    let norm = strip_neg_adverbs_all(
        &tail
            .replace("지는 ", "지 ")
            .replace("지도 ", "지 ")
            .replace("아닙니다", "아니다")
            .replace("아닙니까", "아니다"),
    );
    if [
        "없지 않",
        "없지 아니",
        "아니지 않",
        "아니지 아니",
        "없다고 할 수 없",
        "없다고 말할 수 없",
        "없다고 볼 수 없",
        "없다고 보기 어렵",
        "없다고 보기 곤란",
        "없다고 단정할 수 없",
        "없다고 단정하기 어렵",
        "없다 할 수 없",
        "없어서는 아니",
        "없어서는 안 ",
        "없어서는 안된",
        "없으면 아니",
        "아니라고 할 수 없",
        "아니라고 말할 수 없",
        "아니라고 볼 수 없",
        "아니라고 보기 어렵",
        "아니라고 보기 곤란",
        "아니라고 단정할 수 없",
        "아니라고 단정하기 어렵",
        "아니라 할 수 없",
    ]
    .iter()
    .any(|p| norm.starts_with(p))
    {
        return true;
    }
    // `없는/없다는/아닌/아니라는` + `것/바` + (`은`·`이`·`도`·복합 보조사 `조차(는/도)`·`마저(는/도)`·
    // `까지(는/도)`) + `아니…` (#94 r22 gemini validNB-1, #94 r23 gemini validNB-2①):
    // `근거가 없는 것조차도 아니다`·`이유가 없는 바조차 아니다`·`없는 것마저도 아니다`.
    for head in [
        "없는 것",
        "없는 바",
        "없다는 것",
        "없다는 바",
        "아닌 것",
        "아닌 바",
        "아니라는 것",
        "아니라는 바",
    ] {
        let Some(r) = norm.strip_prefix(head) else {
            continue;
        };
        let r = r.trim_start();
        if r.starts_with("아니") {
            return true;
        }
        for p in [
            "은",
            "는",
            "이",
            "가",
            "도",
            "조차는",
            "조차도",
            "조차",
            "마저는",
            "마저도",
            "마저",
            "까지는",
            "까지도",
            "까지",
        ] {
            if let Some(after) = r.strip_prefix(p) {
                if after.trim_start().starts_with("아니") {
                    return true;
                }
            }
        }
    }
    false
}

/// 명사술어형 반박의 논항 명사(`근거`·`이유`·`타당성`·`사실`)를 수식하는 반박·배제 관형사형인가
/// (#94 r22 gemini validNB-1): `배척할 이유가 없다`·`부정할 근거가 없다`·`부인할 이유가 없다`·
/// `배제할 타당성이 없다`처럼 "반박할 근거가 없다"는 반박이 성립하지 않는다는 뜻이므로
/// 명사술어형 반박이 아니다. 반면 `받아들일 이유가 없다`·`인정할 근거가 없다`는 받아들이지 않겠다는
/// 반박 그 자체이므로 포함하지 않는다.
fn is_rejection_adnominal(tok: &str) -> bool {
    [
        "배척", "부정", "부인", "배제", "반박", "논박", "기각", "비판",
    ]
    .iter()
    .any(|s| {
        tok.strip_prefix(s).is_some_and(|r| {
            ["할", "하는", "해야", "하여야", "하려는", "하자는"]
                .iter()
                .any(|e| r.starts_with(e))
        })
    })
}

/// 논항 명사 앞(부사·관형성 수식어 건너뜀)에 반박·배제 관형사형이 놓였는가 (#94 r22 gemini validNB-1).
fn has_rejection_adnominal_before(all: &[&str], idx: usize) -> bool {
    let mut k = idx;
    let mut steps = 0;
    while k > 0 && steps < 3 {
        k -= 1;
        steps += 1;
        let t = all[k];
        if is_adverbial_token(t) {
            continue;
        }
        if is_rejection_adnominal(t) {
            return true;
        }
        // 관형성 수식어(`만한`·`합리적`·`객관적인` …)와 당위 보조관형사 `할`(`배척하여야 할`·`배척해야 할`),
        // 부정·지시 관형사(`아무런`·`별다른`·`다른` …)는 한 칸 더 건너본다 (#94 r23 gemini validNB-2②).
        if t.ends_with("한")
            || t.ends_with('적')
            || t.ends_with("적인")
            || [
                "할",
                "아무런",
                "아무",
                "별다른",
                "별",
                "다른",
                "어떠한",
                "어떤",
                "어느",
                "무슨",
                "그런",
                "이런",
                "저런",
                "그러한",
                "이러한",
                "모든",
                "온갖",
                "여러",
                "각",
                "그",
            ]
            .contains(&t)
        {
            continue;
        }
        return false;
    }
    false
}

/// 명사술어형 반박(`근거가 (전혀) 없다`·`이유 없다`·`타당성이 없다`·`사실이 (결코) 아니다`)인가
/// (#94 r21 validNB-3). 논항 명사 뒤 부사 개재(`전혀`·`결코` 등)를 허용하고 `없…`·`아니…` 술어를 본다.
/// 술어 자체의 2차 부정(`없지 않다`·`없는 것은 아니다`·`아닌 것은 아니다`)과 논항 앞 반박·배제
/// 관형사형(`배척할 이유가 없다`)은 각각 극성을 한 번씩 뒤집는다 (#94 r22 gemini validNB-1).
fn noun_predicate_rejection_at(all: &[&str], idx: usize) -> bool {
    if noun_rejection_subject(all[idx]).is_none() {
        return false;
    }
    let mut j = idx + 1;
    while let Some(&t) = all.get(j) {
        if is_adverbial_token(t) {
            j += 1;
            continue;
        }
        if !(t.starts_with("없") || t.starts_with("아니")) {
            return false;
        }
        let neg2 = noun_predicate_rejection_negated(&all[j..].join(" "));
        let rejection_adnominal = has_rejection_adnominal_before(all, idx);
        return neg2 == rejection_adnominal;
    }
    false
}

/// 스코프 안에 명사술어형 반박이 있는가 (#94 r21 validNB-3).
fn has_noun_predicate_rejection(seg: &str) -> bool {
    let toks: Vec<&str> = seg
        .split_whitespace()
        .map(|t| t.trim_end_matches([',', '.', '·']))
        .collect();
    (0..toks.len()).any(|i| noun_predicate_rejection_at(&toks, i))
}

/// 닫힌 목록 밖의 일반 반박 술어 어절(`찬성할 수 없다`·`따를 수 없다`·`지지할 수 없다`·`공감하기 어렵다` …)인가
/// (#94 r20 validNB-4). `-ㄹ` 받침 관형사형 + `수(는/도) 없…` 또는 `-기` + `어렵/곤란/힘들` 결합을 본다.
fn is_generic_rejection_predicate_at(all: &[&str], idx: usize) -> bool {
    let tok = all[idx];
    let next = all.get(idx + 1).copied().unwrap_or("");
    let after_next = all.get(idx + 2).copied().unwrap_or("");
    let has_rieul = tok
        .chars()
        .last()
        .and_then(|c| (c as u32).checked_sub(0xAC00))
        .is_some_and(|d| d < 11172 && d % 28 == 8);
    if has_rieul {
        if matches!(next, "수" | "수는" | "수도") && after_next.starts_with("없") {
            return true;
        }
        if next.starts_with("수없") {
            return true;
        }
    }
    // 명사술어형 반박(`근거가 없다`·`이유가 없다`·`타당성이 없다`·`근거도 없다`·`근거가 전혀 없다`·
    // `사실이 결코 아니다`)도 반박 술어로 본다 (#94 r20 gemini validNB-3③, #94 r21 validNB-3).
    if noun_predicate_rejection_at(all, idx) {
        return true;
    }
    if tok.ends_with('기') && tok.chars().count() >= 2 {
        if ["어렵", "어려우", "곤란", "힘들"]
            .iter()
            .any(|e| next.starts_with(e))
        {
            return true;
        }
        if next == "쉽지" && (after_next.starts_with("않") || after_next.starts_with("아니")) {
            return true;
        }
    }
    false
}

/// 반박 술어의 논항이 되는 명사구 토큰(주어·목적격 조사)에서 조사를 뗀 어간을 돌려준다 (#94 r19).
fn argument_noun_stem(tok: &str) -> Option<&str> {
    // 동사 활용형(`보더라도`·`되어도`·`해도` …)은 논항 명사구가 아니다.
    if [
        "더라도",
        "아도",
        "어도",
        "해도",
        "고도",
        "서도",
        "면서도",
        "는데도",
        "은데도",
    ]
    .iter()
    .any(|e| tok.ends_with(e))
    {
        // `견해도`·`이해도`·`오해도`·`피해도`는 한자어 명사 + 보조사 `도`다 (#94 r20 gemini validNB-1).
        let noun_haedo = tok
            .strip_suffix("해도")
            .is_some_and(|h| ["견", "이", "오", "피"].contains(&h));
        if !noun_haedo {
            return None;
        }
    }
    // `조차`·`마저`·`까지`·`만`계 보조사도 논항 조사로 벗긴다 (#94 r20 validNB-3 `새 주장조차`·`다른 주장마저`).
    const PARTICLE_SUFFIXES: &[&str] = &[
        "조차도",
        "조차는",
        "조차",
        "마저도",
        "마저는",
        "마저",
        "까지도",
        "까지는",
        "까지",
        "만은",
        "만도",
        "만",
        "은",
        "는",
        "이",
        "가",
        "도",
        "을",
        "를",
    ];
    let Some(stem) = PARTICLE_SUFFIXES.iter().find_map(|p| tok.strip_suffix(p)) else {
        return None;
    };
    if stem.is_empty()
        || ["수", "것", "바", "때", "데", "등", "중", "줄", "없"].contains(&stem)
        || ["이", "그", "저", "이것", "그것", "해당", "위"].contains(&stem)
    {
        return None;
    }
    if stem.ends_with("로") || stem.ends_with("으로") {
        return None;
    }
    // 여격(`에게`·`한테`·`께`)은 반박 대상 논항이 아니다 (`제3자에게도 받아들여질 수 없다`, #94 r19 gemini validNB-1).
    if ["에게", "에게서", "한테", "한테서", "께", "께서"]
        .iter()
        .any(|e| stem.ends_with(e))
    {
        return None;
    }
    Some(stem)
}

/// `역시`/`또한` 앞에 조사 없이 놓인 명사구 토큰인가 (#94 r19).
fn is_plain_noun_token(tok: &str) -> bool {
    tok.chars().count() >= 2
        && !is_adverbial_token(tok)
        && !["수", "것", "바", "때", "데", "등", "중", "줄", "없"].contains(&tok)
}

/// 부정 연결(`-지 않고`·`-지 않으며`·`-지 아니하며`·`-지 않고서` 등) 뒤에 새 주어가 이어지는가
/// (#94 r19). `…해석은 명백하지 않고 별개 주장은 받아들일 수 없다`처럼 연결 뒤에 반박 술어의
/// 논항(주어·목적어)이 앞 부정 주장이 아닌 다른 명사구로 새로 놓이면 앞 부정 주장이 아니라 다른
/// 절을 향한 반박이므로 연결 앞에서 스코프를 자른다.
/// 반박 술어(`받아들일 수 없다`·`인정할 수 없다`·`타당하지 않다` …) 바로 앞(부사 개재 허용)의
/// 논항 명사구가 지시 관형어로 앞 주장을 다시 가리키면(`그 주장은`·`같은 취지의 주장 역시`·
/// `이전 주장 역시`·`동일한 주장은`·`그런 주장은` …) 같은 주장의 반박이므로 자르지 않는다.
/// 반면 `그 반대 주장은`·`그러한 반대 주장 역시`처럼 지시 관형어와 주어 사이에 다른 관점을
/// 가리키는 수식어(`반대`)가 끼면 같은 주장 수식이 아니므로 새 절로 본다 (#94 r19 muse validNB-5).
/// `같은 취지의 주장`처럼 관형격(`…의`) 의존 명사구를 사이에 둔 경우만 두 어절 앞 지시어를
/// 같은 주장 수식으로 허용하며(`그 밖의 주장`·`그 외의 주장`·`그 반대의 주장`은 제외),
/// `앞서 언급한 주장`·`위에서 언급한 주장`류 선행 참조 관형구도 같은 주장으로 본다 (fnhid validNB-3/4).
/// 별개 주관 수식어(`별개`·`다른`·`새로운`·`독립된`·`상이한`·`제2의`·
/// `독자적인`·`여타`·`또 하나의`·`그 밖의`)는 지시 관형어가 아니므로 새 절로 본다.
/// 반박 술어의 논항이 아닌 수식(`새로운 근거가 없어 같은 주장도…`·`새로운 자료를 보더라도 같은
/// 주장은…`·`다른 근거를 들어…`·`별도로 심리할 필요도 없이…`·`독립적으로 보더라도…`·`제3자에게도…`)은
/// 자르지 않고, 반박 술어가 연결 바로 뒤에 오면(`…않고 받아들일 수 없다`) 자르지 않는다
/// (#94 r19 muse validNB-3/4, gemini validNB-1/3).
fn neg_connective_opens_new_clause(after: &str) -> bool {
    let all: Vec<&str> = after
        .split_whitespace()
        .map(|t| t.trim_end_matches([',', '.', '·']))
        .collect();
    let Some(pred) = all.iter().enumerate().find_map(|(i, t)| {
        (is_rejection_predicate_token(t) || is_generic_rejection_predicate_at(&all, i)).then_some(i)
    }) else {
        return false;
    };
    // 반박 술어 바로 앞에서 부사(`쉽게`·`결코` …)를 건너뛰며 논항 명사구를 찾는다.
    let mut i = pred;
    loop {
        if i == 0 {
            return false;
        }
        i -= 1;
        if is_adverbial_token(all[i]) {
            continue;
        }
        break;
    }
    // `역시`/`또한`은 명사구 뒤에 붙으므로 한 어절 앞의 명사구를 논항으로 본다.
    let mut with_yeoksi = false;
    if all[i] == "역시" || all[i] == "또한" {
        if i == 0 {
            return false;
        }
        i -= 1;
        with_yeoksi = true;
    }
    if is_anaphoric_word(all[i]) {
        return false;
    }
    let is_argument = if with_yeoksi {
        is_plain_noun_token(all[i])
    } else {
        argument_noun_stem(all[i]).is_some()
    };
    if !is_argument {
        return false;
    }
    // 수식어 없는 단독 논항(`…않고 주장은 받아들일 수 없다`)은 지시 관형어 없이도 앞 주장을 되받으므로
    // 같은 주장으로 본다 (#94 r20 validNB-7). 절 선두에 부사만 놓인 단독 논항(`결국 주장은`·
    // `오히려 해석은`·`결국 주장 역시`)도 같다 (#94 r21 validNB-4).
    // 단 `주장`·`해석`류 논증 명사에 한정한다.
    if i == 0 || all[..i].iter().all(|t| is_adverbial_token(t)) {
        let stem = if with_yeoksi {
            all[i]
        } else {
            argument_noun_stem(all[i]).unwrap_or(all[i])
        };
        if [
            "주장", "해석", "논지", "견해", "의견", "입장", "취지", "요지", "내용", "판단",
        ]
        .contains(&stem)
        {
            return false;
        }
    }
    // 직전 한 어절, 또는 관형격(`…의`) 의존 명사구를 사이에 둔 두 어절 앞의 지시 관형어만 같은 주장 수식이다.
    if i >= 1 && is_anaphoric_word(all[i - 1]) {
        return false;
    }
    if i >= 2 {
        if is_anaphoric_word(all[i - 2]) && genitive_gap_ok(all[i - 1]) {
            return false;
        }
        // `앞서 언급한 주장`·`앞서 설명한 해석`·`위에서 언급한 주장`·`기존에 제기된 주장`의 선행 참조 관형구
        // (#94 r19 fnhid validNB-4, #94 r20 validNB-7).
        if [
            "앞서",
            "앞에서",
            "위에서",
            "기존",
            "기존에",
            "종전",
            "종전에",
            "이전에",
            "당초",
            "당초에",
            "이미",
        ]
        .contains(&all[i - 2])
            && (all[i - 1].ends_with("한")
                || all[i - 1].ends_with("된")
                || all[i - 1].ends_with("본"))
        {
            return false;
        }
    }
    true
}

/// 지시 관형어와 주어 사이에 낄 수 있는 관형격 의존 명사구인가 (#94 r19·r20).
/// `같은 취지의 주장`·`같은 맥락의 주장`처럼 내용 의존 명사만 같은 주장 수식으로 허용한다.
/// `그 밖의 주장`·`그 외의 주장`·`그 반대의 주장`과 `그 원고의 주장은`·`이러한 피고의 주장 역시`처럼
/// 소유자를 가리키는 관형격은 다른 주장으로 본다 (#94 r19 fnhid validNB-3, #94 r20 validNB-6).
fn genitive_gap_ok(tok: &str) -> bool {
    tok.strip_suffix('의')
        .is_some_and(|n| ["취지", "맥락", "요지", "논지", "내용", "뜻", "의미"].contains(&n))
}

/// 부정 주장의 반박 여부를 판단할 인접 스코프만 남긴다 (#94 validNB-2 r11, validNB-1 r12): 대조 전환(`그러나` 등)·
/// 문장 종결·절 연결 어미(`-고`/`-며`/`-지만`/`-으나`/`-는데`/`-거나`) 뒤의 반박 표현은 앞 부정 주장이
/// 아니라 다른 절·다른 주장을 향한 것이므로 스코프 밖으로 둔다. 인용 종결(`-다고`/`-라고`)과 `'고'` 종성
/// 법률 명사·보조용언은 절 경계로 자르지 않는다.
fn negation_claim_rejection_scope(t: &str) -> &str {
    let mut end = t.len();
    // 대조 전환어는 어절 경계에서만 인정한다: `아닙니다만`·`입니다만`처럼 다른 어절 내부에
    // 포함된 `다만`에서 스코프를 자르면 계사 부정 삼중부정을 놓친다 (#94 r19 fnhid validNB-1).
    for w in ["그러나", "하지만", "다만", "반면", "그런데"] {
        let mut from = 0;
        while let Some(rel) = t[from..].find(w) {
            let i = from + rel;
            let before_ok = t[..i]
                .chars()
                .last()
                .is_none_or(|c| c.is_whitespace() || ",.;:()'\"".contains(c));
            let after_ok = t[i + w.len()..]
                .chars()
                .next()
                .is_none_or(|c| c.is_whitespace() || ",.;:()'\"".contains(c));
            if before_ok && after_ok {
                end = end.min(i);
                break;
            }
            from = i + w.len();
        }
    }
    for p in ['.', ';', '?', '!', '\n'] {
        if let Some(i) = t.find(p) {
            end = end.min(i);
        }
    }
    let mut offset = 0;
    let mut prev_bare = "";
    for tok in t.split_whitespace() {
        if let Some(i) = t[offset..].find(tok) {
            offset += i;
        }
        let start = offset;
        offset += tok.len();
        if start >= end {
            break;
        }
        let bare = tok.trim_end_matches([',', '.', '·']);
        // `타당하지 않고/아니하고/않으며 …`의 부정 연결은 반박 서술어 자체이므로
        // 절 경계로 자르면 `타당하지 않` 반박 패턴이 절단돼 거짓 억제된다 (#94 r13).
        // 다만 연결 뒤에 새 주어가 오면 무관한 절의 반박이므로 연결 앞에서 자른다 (#94 r14 validNB-3).
        let neg_connective = (prev_bare.ends_with('지')
            || prev_bare.ends_with("지는")
            || prev_bare.ends_with("지도"))
            && (bare.starts_with("않") || bare.starts_with("아니"));
        prev_bare = bare;
        if neg_connective {
            if neg_connective_opens_new_clause(t.get(offset..end).unwrap_or("")) {
                end = start;
                break;
            }
            continue;
        }
        // 계사 부정 연결형(`아니지만`·`아니며`·`아니나`…)도 극성 자체이므로 절 경계로 자르지 않는다.
        // 뒤에 새 논항이 오면 그 앞에서 자르고, 아니면 스코프를 이어 삼중부정을 본다 (#94 r19).
        if bare.starts_with("아니")
            && ["지만", "으나", "나", "며", "면서", "는데", "은데", "거나"]
                .iter()
                .any(|e| bare.ends_with(e))
        {
            if neg_connective_opens_new_clause(t.get(offset..end).unwrap_or("")) {
                end = start;
                break;
            }
            continue;
        }
        if bare.ends_with('고') {
            if is_non_clausal_go_token(bare) {
                continue;
            }
            end = start;
            break;
        }
        if ["며", "면서", "지만", "으나", "는데", "은데", "거나"]
            .iter()
            .any(|e| bare.ends_with(e))
        {
            end = start;
            break;
        }
    }
    t[..end].trim_end()
}

/// 반박 표현 자체가 인용(`-다고` + 선택적 보조사 `는`/`도`/`만`)되어 다시 부정되는 삼중부정인가
/// (#94 validNB-3 r11, validNB-2 r12): `부정할 수 없다고(는) 할 수 없다`, `받아들일 수 없다고(도) 보기 어렵다` 등.
fn is_rejection_requoted_negated(after_rejection: &str) -> bool {
    let r = after_rejection.trim_start();
    // 인용 종결(`-는다고/은다고/던다고/다고/라고`)만 재인용으로 본다. 맨 `고`까지 허용하면
    // `타당하지 않고 받아들일 수 없다`처럼 부정 연결(`-지 않고`) 뒤의 같은 주장 반박을
    // 삼중부정으로 오인해 양성을 거짓 억제한다 (#94 r15 validNB-4).
    for tag in ["는다고", "은다고", "던다고", "다고", "라고"] {
        if let Some(rest) = r.strip_prefix(tag) {
            for aux in [
                "까지는",
                "까지도",
                "까지",
                "조차도",
                "조차는",
                "조차",
                "마저도",
                "마저는",
                "마저",
                "만은",
                "만도",
                "만",
                "는",
                "도",
                "",
            ] {
                if let Some(after_aux) = rest.strip_prefix(aux) {
                    if after_aux.starts_with(char::is_whitespace) {
                        return is_anira_litotes(after_aux)
                            || is_generic_rejection_negated(after_aux);
                    }
                }
            }
        }
    }
    false
}

/// 재인용된 부정(`-다고만은/조차도/마저도`) 뒤 2차 반박 술어를 닫힌 목록 밖까지 본다 (#94 r16 validNB-1):
/// `찬성할 수 없다`·`공감하기 어렵다`·`따를 수 없다`처럼 관형사형(`-ㄹ` 종성) + `수 없다` 또는
/// `-기` + `어렵다/곤란하다/힘들다` 결합이면 용언 종류와 상관없이 삼중부정이다.
fn is_generic_rejection_negated(after: &str) -> bool {
    let s = strip_neg_adverbs(after);
    let Some(tok) = s.split_whitespace().next() else {
        return false;
    };
    let rest = s[tok.len()..].trim_start();
    let last_has_rieul_jongseong = tok
        .chars()
        .last()
        .and_then(|c| (c as u32).checked_sub(0xAC00))
        .is_some_and(|d| d < 11172 && d % 28 == 8);
    if last_has_rieul_jongseong {
        let tail = strip_neg_adverbs(rest);
        return ["수 없", "수없", "수는 없", "수는없", "수도 없", "수도없"]
            .iter()
            .any(|neg| tail.starts_with(neg));
    }
    if tok.chars().count() < 2 {
        return false;
    }
    for suf in [
        "하기가",
        "하기는",
        "하기도",
        "하기란",
        "하기",
        "기가",
        "기는",
        "기도",
        "기란",
        "기",
    ] {
        if let Some(base) = tok.strip_suffix(suf) {
            if !base.is_empty() {
                let tail = strip_neg_adverbs(rest);
                return ["어렵", "어려우", "곤란", "힘들", "쉽지 아니", "쉽지 않"]
                    .iter()
                    .any(|neg| tail.starts_with(neg));
            }
        }
    }
    false
}

/// 스코프 안에서 반박·부정 표현이 인용되어 다시 부정되는 삼중부정이 있는가 (#94 validNB-3 r11).
fn has_requoted_negation(seg: &str) -> bool {
    for neg in ["수 없", "수는 없", "수도 없", "어렵", "곤란", "않", "없"] {
        let mut from = 0;
        while let Some(i) = seg[from..].find(neg) {
            let pos = from + i + neg.len();
            if is_rejection_requoted_negated(&seg[pos..]) {
                return true;
            }
            from = pos;
        }
    }
    false
}

/// 명사화·인용 계사 부정(`아님을…`, `아니라고…`, `아니라는 주장…`) 뒤에서 그 부정 주장 자체가
/// 반박되는 이중부정인가 (#94 validNB-1 r10/r11). 반박이 없으면 명사화·인용형도 직접 계사 부정과
/// 같은 극성이므로 억제하고, `아니라는 주장은 받아들일 수 없다`·`아니라고 할 수 없다`·
/// `아님을 부정할 수 없다`처럼 인접 스코프에서 반박이 있을 때만 위임을 보존한다. 반박 자체가 다시
/// 부정되는 삼중부정(`…수 없는 것은 아니다`, `…부정할 수 없다고 할 수 없다`)은 보존하지 않는다.
fn is_negation_claim_rejected(tail: &str) -> bool {
    let t = strip_neg_adverbs(tail);
    // 대조 전환·절 경계 뒤의 무관한 반박 표현은 앞 부정 주장의 반박으로 보지 않는다 (#94 validNB-2).
    let seg = negation_claim_rejection_scope(t);
    // 보조사 결합 부정 연결(`타당하지는 않고`·`수 없지는 않…`)의 `-지는/-지도`를 평서형 `-지`로 정규화해
    // 반박 패턴을 대조한다 (#94 r20 gemini validNB-2).
    let seg_particle = seg.replace("지는 ", "지 ").replace("지도 ", "지 ");
    // 삼중부정 고정 패턴 대조용 정규화 (#94 r18 muse validNB-2, r19 muse validNB-2 / gemini validNB-2):
    // 계사 부정 앞에 개재한 부사(`…바는 결코 아니다`·`…바는 도무지 아니다`·`…것은 분명히 아니다`)와
    // 존댓말 종결(`…바는 아닙니다`·`…것은 아닙니다`)을 부사 없는 평서형(`…바는 아니다`)으로 되돌린
    // 문자열로 대조한다. 부사 집합은 `NEG_POLARITY_ADVERBS` 를 공유한다.
    // #94 r21 validNB-2: 보조사 결합형(`어렵지는`·`곤란하지도`)을 정규화한 `seg_particle` 에서 만들고,
    // 형태상 부사(`완전히`·`절대적으로`)와 공백 포함 다어절 부사(`어떤 경우에도`·`거리낌 없이`)도 모두 제거한다.
    let triple_seg = strip_neg_adverbs_all(&seg_particle)
        .replace("아닙니다", "아니다")
        .replace("아닙니까", "아니다");
    if [
        "수 없는 것은 아니",
        "수 없는 것이 아니",
        "수 없는 것도 아니",
        "수 없는 바는 아니",
        "수 없는 바도 아니",
        "수 없는 바가 아니",
        "수 없다는 것은 아니",
        "수 없다는 것이 아니",
        "수 없다는 것도 아니",
        "수 없다는 것조차 아니",
        "수 없다는 것조차는 아니",
        "수 없다는 것조차도 아니",
        "수 없다는 것마저 아니",
        "수 없다는 것마저는 아니",
        "수 없다는 것마저도 아니",
        "수 없다는 것까지 아니",
        "수 없다는 것까지는 아니",
        "수 없다는 것까지도 아니",
        "수 없다는 바는 아니",
        "수 없다는 바도 아니",
        "수 없다는 바가 아니",
        "수 없다는 바조차 아니",
        "수 없다는 바조차는 아니",
        "수 없다는 바조차도 아니",
        "수 없다는 바마저 아니",
        "수 없다는 바마저는 아니",
        "수 없다는 바마저도 아니",
        "수 없다는 바까지 아니",
        "수 없다는 바까지는 아니",
        "수 없다는 바까지도 아니",
        "수 없지는 않",
        "수 없지도 않",
        "수 없지는 아니",
        "수 없지도 아니",
        "수도 없지 않",
        "수도 없지 아니",
        "어렵지 않",
        "어렵지는 않",
        "어렵지 아니",
        "어렵다는 것은 아니",
        "어렵다는 것이 아니",
        "어렵다는 것도 아니",
        "어렵다는 것조차 아니",
        "어렵다는 것조차는 아니",
        "어렵다는 것조차도 아니",
        "어렵다는 것마저 아니",
        "어렵다는 것마저는 아니",
        "어렵다는 것마저도 아니",
        "어렵다는 것까지 아니",
        "어렵다는 것까지는 아니",
        "어렵다는 것까지도 아니",
        "어렵다는 바는 아니",
        "어렵다는 바도 아니",
        "어렵다는 바가 아니",
        "어렵다는 바조차 아니",
        "어렵다는 바조차는 아니",
        "어렵다는 바조차도 아니",
        "어렵다는 바마저 아니",
        "어렵다는 바마저는 아니",
        "어렵다는 바마저도 아니",
        "어렵다는 바까지 아니",
        "어렵다는 바까지는 아니",
        "어렵다는 바까지도 아니",
        "곤란하다는 것은 아니",
        "곤란하다는 것이 아니",
        "곤란하다는 것도 아니",
        "곤란하다는 바는 아니",
        "곤란하다는 바도 아니",
        "곤란하다는 바가 아니",
        "어려운 것은 아니",
        "어려운 것이 아니",
        "어려운 것도 아니",
        "어려운 바는 아니",
        "어려운 바도 아니",
        "어려운 바가 아니",
        "곤란한 것은 아니",
        "곤란한 것이 아니",
        "곤란한 것도 아니",
        "곤란한 바는 아니",
        "곤란한 바도 아니",
        "곤란한 바가 아니",
        "수 없지 않",
        "수 없지 아니",
        "않지 않",
        "않지 아니",
        "곤란하지 않",
        "곤란하지 아니",
    ]
    .iter()
    .any(|p| triple_seg.contains(p))
    {
        return false;
    }
    // 피동·형용 반박 술어가 관형형 부정으로 다시 부정되는 삼중부정 (`수긍되지 않는 것은 아니다`·
    // `부정되지 아니하는 것은 아니다`·`인정되지 아니하는 바는 아니다`·`타당하지 않은 것은 아니다`)
    // (#94 r23 gemini validNB-1②).
    if has_adnominal_negated_rejection(&triple_seg) {
        return false;
    }
    // `사실이 아니라고 볼 수 없다`·`근거가 없다고 단정할 수 없다`처럼 명사술어 부정(`아니라고`·`없다고`)을
    // 판단·인용 술어로 다시 부정하는 곡언법은 부정의 부정이므로 반박으로 세지 않는다
    // (#94 r23 gemini validNB-2①).
    if has_quoted_fact_negation_litotes(&seg_particle) {
        return false;
    }
    // 반박 자체가 인용되어 다시 부정되는 삼중부정은 보존하지 않는다 (#94 validNB-3).
    if has_requoted_negation(seg) {
        return false;
    }
    // `아니라고 할/말할/볼 수 없다`, `아니라고 보기 어렵다` 등 인용 직후 곡언법.
    if is_anira_litotes(seg) {
        return true;
    }
    [
        "받아들일 수 없",
        "받아들일수 없",
        "받아들일 수는 없",
        "받아들일수는 없",
        "받아들이기 어렵",
        "받아들이기 곤란",
        "받아들여질 수 없",
        "받아들여지지 않",
        "받아들여지지 아니",
        "받아들일 수 있는 것은 아니",
        "받아들일 수 있는 것이 아니",
        "인정할 수 없",
        "인정할수 없",
        "인정할 수는 없",
        "인정하기 어렵",
        "인정될 수 없",
        "인정되지 않",
        "인정되지 아니",
        "부정할 수 없",
        "부정할수 없",
        "부정할 수는 없",
        "부정하기 어렵",
        "부정될 수 없",
        "부정될수 없",
        "부정될 수는 없",
        "부정될수는 없",
        "부정될 수도 없",
        "부인할 수 없",
        "부인할수 없",
        "부인할 수는 없",
        "부인하기 어렵",
        "부인될 수 없",
        "부인될수 없",
        "부인될 수는 없",
        "부인될수는 없",
        "부인될 수도 없",
        "부정되지 않",
        "부정되지 아니",
        "부인되지 않",
        "부인되지 아니",
        "단정할 수 없",
        "단정할수 없",
        "단정할 수는 없",
        "단정하기 어렵",
        "부정하여야",
        "부인하여야",
        "부정해야",
        "부인해야",
        "동의할 수 없",
        "수긍할 수 없",
        "납득할 수 없",
        "수용할 수 없",
        "수긍될 수 없",
        "납득될 수 없",
        "수용될 수 없",
        "수긍되지 않",
        "수긍되지 아니",
        "납득되지 않",
        "납득되지 아니",
        "수용되지 않",
        "수용되지 아니",
        "타당하지 않",
        "타당하지 아니",
        "옳지 않",
        "옳지 아니",
        "성립하지 않",
        "성립하지 아니",
        "성립될 수 없",
        "것은 아니",
        "것이 아니",
        "바는 아니",
        "분명하지 않",
        "분명하지 아니",
        "명백하지 않",
        "확실하지 않",
    ]
    .iter()
    .any(|p| rejection_pattern_hit(p, seg, &seg_particle))
        || has_rejection_predicate_variant(seg, &seg_particle)
        || has_noun_predicate_rejection(&seg_particle)
}

/// `사실이 아니라고 볼 수 없다`·`근거가 없다고 단정할 수 없다`처럼 명사술어 부정(`아니라고`·`없다고`)을
/// `볼 수 없`·`보기 어렵`·`단정할 수 없`·`단정하기 어렵` 같은 판단·인용 술어로 다시 부정하는 곡언법인가
/// (#94 r23 gemini validNB-2①). 이는 부정 주장의 반박이 아니라 부정의 부정이므로 반박으로 세지 않는다.
fn has_quoted_fact_negation_litotes(seg: &str) -> bool {
    let toks: Vec<&str> = seg.split_whitespace().collect();
    for i in 0..toks.len() {
        if !matches!(toks[i], "아니라고" | "없다고") {
            continue;
        }
        let mut j = i + 1;
        while j < toks.len() && is_adverbial_token(toks[j]) {
            j += 1;
        }
        let Some(&v) = toks.get(j) else {
            continue;
        };
        if !matches!(v, "볼" | "보기" | "단정할" | "단정하기") {
            continue;
        }
        let after_v = toks.get(j + 1).copied().unwrap_or("");
        let after_v2 = toks.get(j + 2).copied().unwrap_or("");
        let impossible_neg = matches!(v, "볼" | "단정할")
            && matches!(after_v, "수" | "수는" | "수도")
            && after_v2.starts_with("없");
        let impossible_neg_nospace = matches!(v, "볼" | "단정할") && after_v.starts_with("수없");
        let difficulty_neg = matches!(v, "보기" | "단정하기")
            && ["어렵", "어려우", "곤란", "힘들"]
                .iter()
                .any(|e| after_v.starts_with(e));
        if impossible_neg || impossible_neg_nospace || difficulty_neg {
            return true;
        }
    }
    false
}

/// 피동·판단 반박 술어가 관형형 부정(`-지 않는/아니하는/않은/아니한`·`-는다는`)을 받아
/// 다시 부정되는 삼중부정인가 (#94 r23 gemini validNB-1②): `수긍되지 않는 것은 아니다`·
/// `부정되지 아니하는 것은 아니다`·`인정되지 아니하는 바는 아니다`·`타당하지 않은 것은 아니다`.
/// 부정 관형형(`않는`·`아니하는`·`않은`·`아니한` …) 뒤 `것/바` 2차 부정 프레임이 오면 반박 자체가
/// 다시 부정된 것이므로 반박으로 세지 않는다.
fn has_adnominal_negated_rejection(seg: &str) -> bool {
    let toks: Vec<&str> = seg.split_whitespace().collect();
    for i in 1..toks.len() {
        if ![
            "것은",
            "것이",
            "것도",
            "것조차",
            "것조차는",
            "것조차도",
            "것마저",
            "것마저는",
            "것마저도",
            "것까지",
            "것까지는",
            "것까지도",
            "바는",
            "바도",
            "바가",
            "바조차",
            "바조차는",
            "바조차도",
            "바마저",
            "바마저는",
            "바마저도",
            "바까지",
            "바까지는",
            "바까지도",
        ]
        .contains(&toks[i])
        {
            continue;
        }
        let next = toks.get(i + 1).copied().unwrap_or("");
        if !next.starts_with("아니") {
            continue;
        }
        if [
            "않는",
            "않는다는",
            "않은",
            "않았다는",
            "않았는",
            "않았던",
            "않던",
            "아니하는",
            "아니한다는",
            "아니한",
            "아니했다는",
            "아니었다는",
            "아니었는",
            "아니었던",
            "아니했던",
        ]
        .iter()
        .any(|e| toks[i - 1].ends_with(e))
        {
            return true;
        }
    }
    false
}

/// 직접 반박 술어를 피동·보조사 결합까지 대칭 확장해 대조한다 (#94 r23 gemini validNB-1①).
/// `수긍될/납득될/수용될/인정될/받아들여질/성립될` 등이 `수 없` 단일형만 보유해
/// `…인정될 수는 없다`·`…받아들여질 수도 없다`가 거짓 억제되던 비대칭을 없애고,
/// `수긍하기/납득하기/수용하기 어렵(곤란)`·피동 `-지 않/아니` 결합도 함께 대조한다.
fn has_rejection_predicate_variant(seg: &str, seg_particle: &str) -> bool {
    const RIEUL_STEMS: &[&str] = &[
        "수긍할",
        "수긍될",
        "납득할",
        "납득될",
        "수용할",
        "수용될",
        "인정할",
        "인정될",
        "받아들일",
        "받아들여질",
        "동의할",
        "성립할",
        "성립될",
        "부정할",
        "부정될",
        "부인할",
        "부인될",
        "단정할",
    ];
    for stem in RIEUL_STEMS {
        for suf in [
            " 수 없",
            "수 없",
            " 수는 없",
            "수는 없",
            " 수도 없",
            "수도 없",
        ] {
            if rejection_pattern_hit(&format!("{stem}{suf}"), seg, seg_particle) {
                return true;
            }
        }
    }
    const GI_STEMS: &[&str] = &[
        "수긍하기",
        "수긍되기",
        "납득하기",
        "납득되기",
        "수용하기",
        "수용되기",
        "인정하기",
        "인정되기",
        "받아들이기",
        "받아들여지기",
        "동의하기",
        "성립하기",
        "성립되기",
        "부정하기",
        "부정되기",
        "부인하기",
        "부인되기",
        "단정하기",
    ];
    for stem in GI_STEMS {
        for suf in [" 어렵", "어렵", " 곤란", "곤란", " 힘들", "힘들"] {
            if rejection_pattern_hit(&format!("{stem}{suf}"), seg, seg_particle) {
                return true;
            }
        }
    }
    const JI_STEMS: &[&str] = &[
        "수긍되지",
        "납득되지",
        "수용되지",
        "인정되지",
        "받아들여지지",
        "성립되지",
        "부정되지",
        "부인되지",
    ];
    for stem in JI_STEMS {
        for suf in [" 않", "않", " 아니", "아니"] {
            if rejection_pattern_hit(&format!("{stem}{suf}"), seg, seg_particle) {
                return true;
            }
        }
    }
    false
}

/// 반박 패턴 `p` 가 스코프 문자열에 2차 부정된 명사술어(`없는 것은 아니`·`아닌 것은 아니` 등)의 일부가
/// 아닌 채로 나타나는가 (#94 r22 gemini validNB-1). `근거가 없는 것은 아니다`처럼 술어(`없는`·`아닌`·`않는`)
/// 위에 붙은 `것은 아니`/`것이 아니`/`바는 아니` 는 반박의 2차 부정이므로 반박 패턴으로 세지 않는다.
fn rejection_pattern_hit(p: &str, seg: &str, seg_particle: &str) -> bool {
    let hit = |s: &str| -> bool {
        // 반박 관형사형 `부정하여야 할 이유가 없다`·`부인해야 할 근거가 없다`의 `부정하여야`/`부인해야`는
        // 명사술어형 반박 판정(`has_rejection_adnominal_before`)이 따로 뒤집으므로 직접 반박 패턴으로 세지 않는다
        // (#94 r23 gemini validNB-2②).
        if matches!(p, "부정하여야" | "부인하여야" | "부정해야" | "부인해야") {
            let mut from = 0;
            while let Some(rel) = s[from..].find(p) {
                let pos = from + rel;
                let after = &s[pos + p.len()..];
                if !(after.starts_with(" 할") || after.starts_with("할")) {
                    return true;
                }
                from = pos + p.len();
            }
            return false;
        }
        if !matches!(p, "것은 아니" | "것이 아니" | "바는 아니") {
            return s.contains(p);
        }
        let mut from = 0;
        while let Some(rel) = s[from..].find(p) {
            let i = from + rel;
            let last = s[..i].split_whitespace().last().unwrap_or("");
            let pred_neg2 = [
                "없는",
                "없다는",
                "없다",
                "없지",
                "없어",
                "없을",
                "없고",
                "아닌",
                "아니라는",
                "아니라고",
                "아니라",
                "아니지",
                "아니다",
                "아님이",
                "아님",
                "아니고",
                "아니며",
                "않는",
                "않는다",
                "않다는",
                "않다",
                "않지",
                "않고",
                "못하는",
                "못한다",
            ]
            .contains(&last);
            if !pred_neg2 {
                return true;
            }
            from = i + p.len();
        }
        false
    };
    hit(seg) || hit(seg_particle)
}

/// 명사화 계사 부정(`아님` + 조사: `아님은`·`아님이`·`아님조차` …)의 논항 꼬리 (#94 r21 validNB-1).
fn nominalized_copula_negation_tail(s: &str) -> Option<&str> {
    let r = s.strip_prefix("아님")?;
    for part in [
        "으로써",
        "으로서는",
        "으로는",
        "으로도",
        "으로",
        "으로서",
        "에도",
        "까지도",
        "까지는",
        "까지",
        "만은",
        "만도",
        "조차도",
        "조차는",
        "조차",
        "마저도",
        "마저는",
        "마저",
        "을",
        "은",
        "이",
        "가",
        "도",
        "에",
        "만",
    ] {
        if let Some(after) = r.strip_prefix(part) {
            if has_post_particle_boundary(after) {
                return Some(after.trim_start());
            }
        }
    }
    None
}

/// 명사화·인용 계사 부정 주장의 꼬리 (`아니라는 주장은 …` → `주장은 …`) (#94 r20 gemini validNB-4).
fn reported_copula_negation_tail(s: &str) -> Option<&str> {
    for reported in [
        "아님이라는",
        "아님이라고",
        "아니라는",
        "아니라고",
        "아니다는",
        "아니다고",
    ] {
        if let Some(r) = s.strip_prefix(reported) {
            if r.is_empty()
                || r.starts_with(char::is_whitespace)
                || ["할", "말할", "볼", "보기", "단정", "해석", "판단", "주장"]
                    .iter()
                    .any(|v| r.starts_with(v))
            {
                return Some(r.trim_start());
            }
        }
    }
    None
}

/// 위임 명사구(`정하는 것/바/사항/경우/일/대상` + 전면부정 조사) 뒤 직접 계사 부정인가 (#93 validNB r8/r9):
/// `조례로 정하는 것이/것은/바는 아니다`, `것이 아니며/아닌/아니라 대통령령으로…`처럼
/// 위임 자체를 부정하면 위임 원자를 방출하지 않는다. 공유 경로라 대통령령 등 기존 대상도 같다.
/// 단 명사화 주장·곡언법·이중부정·여집합 예외 위임은 위임이 서므로 억제하지 않는다.
fn is_direct_copula_negation(rest: &str) -> bool {
    // 계사 부정 앞 개재 부사(`사실상/실제로/명백히/명백하게/분명하게/실질적으로/엄연히/도무지 아니다`)는
    // 극성을 바꾸지 않는다 (#94 validNB-1 r10/r11, r19). NEG_POLARITY_ADVERBS 가 계사 부사 9종을 포함한다.
    let s = strip_neg_adverbs(rest);
    // 0) 명사화·인용 계사 부정(`아님을 명시하여야 한다`, `아니라고 본다`, `아니라는 주장이 있다`)은
    //    뒤에서 그 부정 주장이 반박될 때만 보존하고, 그 외에는 직접 계사 부정과 같이 억제한다.
    if let Some(claim_tail) = reported_copula_negation_tail(s) {
        return !is_negation_claim_rejected(claim_tail);
    }
    // 0-1) 명사화 계사 부정(`아님은`·`아님이`·`아님조차` …)도 꼬리의 반박 여부로 같은 극성을 본다 (#94 r21 validNB-1).
    if let Some(claim_tail) = nominalized_copula_negation_tail(s) {
        return !is_negation_claim_rejected(claim_tail);
    }
    // 1) 이중부정·필연형 선행 제외 (방어 심층 유지: invalidNB-1).
    if [
        "아니지 않",
        "아니지 아니",
        "아니지는 않",
        "아니지는 아니",
        "아니지도 않",
        "아니지도 아니",
        "아니할 수 없",
        "아니할수 없",
        "아니하여서는",
        "아니해서는",
        "아니하여서도",
        "아니해서도",
        "아니면 아니",
        "아니면 안",
        "아니고는",
        "아니고서",
        "아닌 것은 아니",
        "아닌 것도 아니",
        "아닌 것이 아니",
    ]
    .iter()
    .any(|p| s.starts_with(p))
    {
        return false;
    }
    // 2) 2차 부정 앞 부사 개재 이중부정(`아니지 결코 않다`, `아니면 결코 안 된다`, `아닌 것은 결코 아니다`, `아닌 바(는) 아니다`):
    for ji in ["아니지는", "아니지도", "아니지"] {
        if let Some(r) = s.strip_prefix(ji) {
            if has_post_particle_boundary(r) {
                let tail = strip_neg_adverbs(r);
                if starts_with_neg_an(tail) || tail.starts_with(['않', '못']) {
                    return false;
                }
            }
        }
    }
    if let Some(r) = s.strip_prefix("아니면") {
        if has_post_particle_boundary(r) {
            let tail = strip_neg_adverbs(r);
            if starts_with_neg_an(tail) || tail.starts_with('않') {
                return false;
            }
        }
    }
    if let Some(r) = s.strip_prefix("아닌") {
        let r_trim = r.trim_start();
        for noun in ["것", "바", "일", "경우", "셈"] {
            if let Some(after_n) = r_trim.strip_prefix(noun) {
                for part in ["은", "는", "이", "가", "도", ""] {
                    if let Some(after_p) = after_n.strip_prefix(part) {
                        if after_p.starts_with(char::is_whitespace) {
                            let tail = strip_neg_adverbs(after_p);
                            if starts_with_neg_an(tail) || tail.starts_with('않') {
                                return false;
                            }
                        }
                    }
                }
            }
        }
    }
    // 3) `아니라 볼 수 없다`·`아니라 보기 어렵다`·`아니라 할 수 없다`·`아니라할 수 없다` 곡언법 보존
    //    (`아니라 할지라도`·`아니라 하더라도` 양보 부정은 제외):
    if let Some(r) = s.strip_prefix("아니라") {
        if (r.starts_with(char::is_whitespace) || r.starts_with("할") || r.starts_with("볼"))
            && is_anira_litotes(r)
        {
            return false;
        }
    }
    // 4) 관형형 `아닌`: 법원 대체 부정(`것이 아닌 대통령령으로…`)만 억제하고 여집합 예외 위임은 보존한다.
    if let Some(r) = s.strip_prefix("아닌") {
        if r.starts_with(char::is_whitespace) {
            return is_contrastive_source_after_anin(r);
        }
    }
    // 5) 계사 부정 종결·연결형(괄호 단서 `'('` 경계 및 법령 표준 연결어미 포함, #93 validNB-1 r9).
    [
        "아니라 할지라도",
        "아니라할지라도",
        "아니라 하더라도",
        "아니라하더라도",
        "아닙니다",
        "아니었다",
        "아니었으며",
        "아니었던",
        "아니었고",
        "아니므로",
        "아니더라도",
        "아닐지라도",
        "아님에도",
        "아니어서",
        "아니기에",
        "아닌바",
        "아닌데",
        "아니나",
        "아니다",
        "아니며",
        "아니면서",
        "아니고",
        "아니라",
        "아니면",
        "아니오",
        "아니요",
        "아님",
    ]
    .iter()
    .any(|stem| {
        s.strip_prefix(stem).is_some_and(|r| {
            r.is_empty()
                || r.starts_with([' ', '\t', ',', '(', ')', '[', ']', '「', '」', '『', '』'])
        })
    })
}

/// 직접 계사 부정 전용 명사구 머리 (#93 validNB r8/r9).
/// 부분부정 보조사(`만은`·`만도`·`까지는`·`까지도`)와 목적격(`을`·`를`)을 제외하고
/// 전면부정 조사(`조차`·`마저`·`은/는/이/가/도`) + 어절 경계만 허용한다.
fn strip_copula_head(a: &str) -> Option<&str> {
    for noun in ["사항", "경우", "대상", "것", "바", "일"] {
        if let Some(after_noun) = a.strip_prefix(noun) {
            for part in [
                "조차도",
                "조차는",
                "조차",
                "마저도",
                "마저는",
                "마저",
                "은",
                "는",
                "이",
                "가",
                "도",
            ] {
                if let Some(r) = after_noun.strip_prefix(part) {
                    if has_post_particle_boundary(r) {
                        return Some(r);
                    }
                }
            }
        }
    }
    None
}

fn is_negated_nominal_prohib_pred(pred: &str) -> bool {
    let pred = strip_neg_adverbs(pred);
    if starts_with_neg_an(pred) {
        let triple = [
            "아닌 것은 아니",
            "아닌 것도 아니",
            "아닌 것이 아니",
            "아니라고 할 수 없",
            "아니라고 할 수는 없",
            "아니라 할 수 없",
            "아니 되는 것은 아니",
            "안 되는 것은 아니",
        ]
        .iter()
        .any(|p| pred.starts_with(p));
        return !triple;
    }
    if let Some(after_eop) = pred.strip_prefix('없') {
        let valid_end = after_eop.is_empty()
            || [
                "다",
                "으며",
                "고",
                "으므로",
                "으니",
                "어",
                "는바",
                "는 한",
                "음",
                "습니다",
            ]
            .iter()
            .any(|e| after_eop.starts_with(e));
        let triple = [
            "지 아니",
            "지 않",
            "지는 아니",
            "지는 않",
            "는 것은 아니",
            "는 것도 아니",
            "는 것이 아니",
            "어서는 아니",
            "어서는 안",
            "으면 아니",
            "으면 안",
        ]
        .iter()
        .any(|p| after_eop.starts_with(p));
        if valid_end && !triple {
            return true;
        }
    }
    for vstem in [
        "허용되지",
        "허용하지",
        "인정되지",
        "인정하지",
        "정당화되지",
        "정당화하지",
        "두지",
    ] {
        if let Some(after_ji) = pred.strip_prefix(vstem) {
            let after_aux = after_ji
                .strip_prefix('는')
                .or_else(|| after_ji.strip_prefix('도'))
                .unwrap_or(after_ji)
                .trim_start();
            for neg1 in ["아니", "않", "못"] {
                if let Some(after_neg1) = after_aux.strip_prefix(neg1) {
                    return !is_neg2_after_stem(after_neg1);
                }
            }
        }
    }
    for mstem in [
        "허용할 수 없",
        "허용할수 없",
        "허용할 수는 없",
        "허용할수는 없",
        "허용할 수도 없",
        "허용할수도 없",
        "허용될 수 없",
        "허용될수 없",
        "허용될 수는 없",
        "허용될수는 없",
        "허용될 수도 없",
        "허용될수도 없",
        "인정할 수 없",
        "인정할수 없",
        "인정할 수는 없",
        "인정할수는 없",
        "인정할 수도 없",
        "인정할수도 없",
        "인정될 수 없",
        "인정될수 없",
        "인정될 수는 없",
        "인정될수는 없",
        "인정될 수도 없",
        "인정될수도 없",
        "정당화될 수 없",
        "정당화할 수 없",
        "둘 수 없",
        "둘수 없",
        "둘 수는 없",
        "둘수는 없",
        "둘 수도 없",
        "둘수도 없",
        "있을 수 없",
        "있을수 없",
        "있을 수는 없",
        "있을수는 없",
        "있을 수도 없",
        "있을수도 없",
        "할 수 없",
        "할수 없",
        "할 수는 없",
        "할수는 없",
        "할 수도 없",
        "할수도 없",
        "될 수 없",
        "될수 없",
        "될 수는 없",
        "될수는 없",
        "될 수도 없",
        "될수도 없",
    ] {
        if let Some(after_eop) = pred.strip_prefix(mstem) {
            return !is_eop_neg2(after_eop);
        }
    }
    for dstem in [
        "하여서는",
        "해서는",
        "되어서는",
        "돼서는",
        "두어서는",
        "있어서는",
    ] {
        if let Some(r) = pred.strip_prefix(dstem) {
            let r = r.trim_start();
            if starts_with_neg_an(r) {
                let neg2 = ["되는 것은", "되는 것도", "되는 것이", "된 것은"]
                    .iter()
                    .any(|k| {
                        r.find(k)
                            .is_some_and(|i| starts_with_neg_an(r[i + k.len()..].trim_start()))
                    });
                return !neg2;
            }
        }
    }
    // 7) 명사형 불허 용언(`DISALLOWANCE_VERBS` 전 집합) 뒤 당위·불가능·어간 부정 종결 (#93 validNB-1 r5/r6):
    //    `허용되어서는/인정되어서는/용납되어서는/정당화되어서는 아니(안) 된다`, `용납될/용인될 수 없다`,
    //    `용납되지/묵인되지/용인되지 아니한다` 등 금지 자체를 불허하는 서술어는 위임 금지가 아니다.
    //    삼중부정(`허용되지 아니할 수 없다`, `용납될 수 없는 것은 아니다`, `용납될 수 없지는 아니하다`)은
    //    위임 금지로 억제한다.
    for nstem in DISALLOWANCE_VERBS {
        let Some(after_ns) = pred.strip_prefix(nstem) else {
            continue;
        };
        for dstem in [
            "하여서는",
            "하여서도",
            "해서는",
            "해서도",
            "되어서는",
            "되어서도",
            "돼서는",
            "돼서도",
        ] {
            if let Some(r0) = after_ns.strip_prefix(dstem) {
                let r = r0.trim_start();
                if starts_with_neg_an(r) {
                    let neg2 = ["되는 것은", "되는 것도", "되는 것이", "된 것은"]
                        .iter()
                        .any(|k| {
                            r.find(k)
                                .is_some_and(|i| starts_with_neg_an(r[i + k.len()..].trim_start()))
                        });
                    return !neg2;
                }
            }
        }
        for mstem in [
            "할 수 없",
            "할수 없",
            "할 수는 없",
            "할수는 없",
            "할 수도 없",
            "할수도 없",
            "될 수 없",
            "될수 없",
            "될 수는 없",
            "될수는 없",
            "될 수도 없",
            "될수도 없",
        ] {
            if let Some(after_eop) = after_ns.strip_prefix(mstem) {
                return !is_eop_neg2(after_eop);
            }
        }
        for vstem in ["되지", "하지"] {
            if let Some(after_ji) = after_ns.strip_prefix(vstem) {
                let after_aux = after_ji
                    .strip_prefix('는')
                    .or_else(|| after_ji.strip_prefix('도'))
                    .unwrap_or(after_ji)
                    .trim_start();
                for neg1 in ["아니", "않", "못"] {
                    if let Some(after_neg1) = after_aux.strip_prefix(neg1) {
                        return !is_neg2_after_stem(after_neg1);
                    }
                }
            }
        }
    }
    false
}

fn obj_segment_consumed(seg: &str) -> bool {
    let s = seg.trim();
    if s.is_empty() {
        return false;
    }
    if [
        "막론하",
        "막론해",
        "막론한",
        "불문하",
        "불문해",
        "불문한",
        "불구하",
        "불구한",
        "제외하",
        "제외해",
        "제외한",
        "포함하",
        "포함해",
        "포함한",
        "비롯하",
        "비롯해",
        "비롯한",
        "망라하",
        "망라해",
        "망라한",
        "위하",
        "위해",
        "통하",
        "통해",
        "대신하",
        "대신해",
        "고려하",
        "고려해",
        "감안하",
        "감안해",
        "참작하",
        "참작해",
        "방지하",
        "해치",
        "해칠",
        "침해하",
        "통틀",
        "통트는",
        "아우르",
        "아울러",
        "아우르는",
        "합치",
        "합쳐",
        "합하",
        "합해",
        "묶어",
        "제쳐",
        "차치하",
        "뒤로하",
        "앞두",
        "무릅쓰",
        "벗어나",
        "떠나",
        "거쳐",
        "거치",
        "넘어",
        "들어",
        "삼아",
        "삼고",
        "비추어",
        "미루어",
        "이유로",
        "사유로",
        "원인으로",
        "근거로",
        "목적으로",
        "조건으로",
        "전제로",
        "대상으로",
        "기준으로",
        "원칙으로",
        "예외로",
        "계기로",
        "기점으로",
        "끝으로",
        "시작으로",
        "바탕으로",
        "토대로",
        "기초로",
        "배경으로",
        "중심으로",
        "매개로",
        "두지",
        "둠이 없",
        "둠 없이",
        "함이 없",
        "함 없이",
        "것 없이",
        "나위 없이",
        "관계없이",
        "상관없이",
    ]
    .iter()
    .any(|w| s.contains(w))
    {
        return true;
    }
    s.split_whitespace().any(|tok| {
        let t = tok.trim_end_matches(',');
        t.chars().count() >= 2
            && [
                "하고",
                "하고는",
                "하고도",
                "하고서",
                "하고서는",
                "하며",
                "하면서",
                "하여",
                "해서",
                "하되",
                "하면",
                "하더라도",
                "하거나",
                "하기",
                "하므로",
                "않고",
                "않고는",
                "않으며",
                "아니하고",
                "아니하고는",
                "아니하며",
                "못하고",
                "통틀어",
                "통틀어서",
                "아울러",
                "아울러서",
                "합쳐",
                "합쳐서",
                "묶어",
                "묶어서",
                "넘어서",
                "거쳐서",
                "들어서",
                "삼아서",
                "벗어나서",
                "떠나서",
                "두고",
                "놓고",
                "잡고",
                "타고",
                "끼고",
                "안고",
                "쓰고",
            ]
            .iter()
            .any(|suf| t.ends_with(suf))
    })
}

fn has_unconsumed_object_particle(between: &str) -> bool {
    // 공백 단위 어절 중 목적격 조사(`…을`·`…를`)로 끝나는 어절을 찾되,
    // `어떠한 경우를 막론하고`·`이유 여하를 불문하고`·`공익을 위하여`처럼 뒤따르는 부사절 용언이
    // 그 목적어를 소비하면 `금지`의 별개 목적어로 보지 않는다 (#93 validNB-2).
    let mut obj_ends = Vec::new();
    let mut idx = 0;
    for raw in between.split_whitespace() {
        let pos = between[idx..].find(raw).unwrap() + idx;
        let end = pos + raw.len();
        idx = end;
        let tok = raw.trim_end_matches(',');
        if tok.chars().count() >= 2
            && !matches!(tok, "마을" | "가을" | "고을" | "노을")
            && (tok.ends_with('을') || tok.ends_with('를'))
        {
            obj_ends.push((pos, end));
        }
    }
    for (i, &(_, end)) in obj_ends.iter().enumerate() {
        let next_pos = obj_ends.get(i + 1).map_or(between.len(), |&(p, _)| p);
        let seg = between[end..next_pos].trim().trim_start_matches(',').trim();
        if i + 1 < obj_ends.len() && matches!(seg, "" | "또는" | "및" | "이나" | "거나") {
            continue;
        }
        if !obj_segment_consumed(seg) {
            return true;
        }
    }
    false
}

fn between_breaks_prohib_target(between: &str) -> bool {
    let b = between.trim_start();
    if b.is_empty() {
        return false;
    }
    // 1) `것을 위반하여 … 금지한다`·`것을 어기면 … 금지한다`: 앞 절이 `것을`을 이미 목적어로 소비함.
    if ["위반", "어기", "어겨", "어긴"]
        .iter()
        .any(|p| b.starts_with(p))
    {
        return true;
    }
    // 2) 단서 전환(`다만,`)이나 긍정 서술 종결 연결(`허용하되`·`인정하며`·`따르되` 등).
    //    `허용하지 아니하고 금지한다`·`허용하는 것이 아니라 금지한다` 같은 부정 연결은 제외한다 (#93 validNB-2).
    if ["다만,", "다만 ", "따르되", "따르고", "따르며", "따르나"]
        .iter()
        .any(|w| b.contains(w))
    {
        return true;
    }
    for stem in DISALLOWANCE_VERBS
        .iter()
        .copied()
        .chain(["유효", "가능", "존중", "보장"])
    {
        let mut search_from = 0;
        while let Some(rel) = b[search_from..].find(stem) {
            let after_stem = &b[search_from + rel + stem.len()..];
            search_from += rel + stem.len();
            for end in [
                "하되",
                "하며",
                "하나",
                "하지만",
                "되되",
                "되며",
                "되나",
                "되지만",
                "하는 한편",
                "하는 반면",
                "되는 한편",
                "되는 반면",
            ] {
                if after_stem.starts_with(end) {
                    return true;
                }
            }
            for end in ["하고", "되고"] {
                if let Some(after_go) = after_stem.strip_prefix(end) {
                    let ag = after_go.trim_start();
                    if !ag.starts_with("있지 아니")
                        && !ag.starts_with("있지 않")
                        && !ag.starts_with("있는 것은 아니")
                        && !ag.starts_with("있는 것이 아니")
                    {
                        return true;
                    }
                }
            }
        }
    }
    // 3) 부사절에 소비되지 않은 별개 목적어(`…을`·`…를`)가 `금지` 앞에 놓인 경우.
    has_unconsumed_object_particle(b)
}

/// 위임 표현 뒤가 그 위임 자체를 금지하는 문장인가 (`조례로 정하는 것을 금지한다`) (#821, #93).
/// 뒤 절의 금지 대상 언급(`정하는 사항은 금지행위와 구분한다`·`정하는 바에 따라 금지한다`)과
/// 능동·피동 이중부정(`금지하지/되지 아니한다`·`금지할/될 수 없다`·`금지해서는/되어서는 아니 된다` 등)은
/// 위임 금지가 아니며, 삼중부정 의무형(`금지하지 아니하여서는 아니 된다`·`금지되지 아니할 수 없다`·
/// `금지하지 않으면 아니 된다`)과 부사절 개재(`어떠한 경우를 막론하고 금지한다`·`허용하지 아니하고 금지한다`)는
/// 위임 금지로 억제한다 (#22 리뷰, #93 validNB-1~3).
pub(crate) fn ord_deleg_prohibited(after: &str) -> bool {
    let clause = after.split(['.', ';', '\n']).next().unwrap_or("");
    let bounded: String = clause.trim_start().chars().take(120).collect();
    // 직접 계사 부정(`정하는 것/바/사항/경우/일/대상` + 전면부정 조사 + `아니다` 계열)은
    // 비계사 금지·불허 분기(`strip_prohib_head` 전용)와 분리해 먼저 판정한다 (#93 BLK-1/3 r9).
    if let Some(cop_rest) = strip_copula_head(&bounded) {
        let cr = cop_rest.trim_start();
        if is_direct_copula_negation(cr) {
            return true;
        }
        // 명사화·인용 계사 부정 주장(`아니라는 주장은 …`·`아님은/아님이/아님조차 …`)이 반박되면(이중부정=위임 보존)
        // 비계사 불허 분기(`DISALLOWANCE_VERBS`의 `인정할 수 없다` 등)로 흘려 재억제하지 않는다
        // (#94 r20 gemini validNB-4, r21 validNB-1).
        let cr_adv = strip_neg_adverbs(cr);
        if let Some(claim_tail) = reported_copula_negation_tail(cr_adv)
            .or_else(|| nominalized_copula_negation_tail(cr_adv))
        {
            if is_negation_claim_rejected(claim_tail) {
                return false;
            }
        }
    }
    let Some(rest) = strip_prohib_head(&bounded) else {
        return false;
    };
    let rest = rest.trim_start();
    if let Some(pos) = rest.find("금지") {
        let tail = &rest[pos..];
        if is_double_neg_prohib(tail) {
            return false;
        }
        if between_breaks_prohib_target(&rest[..pos]) {
            return false;
        }
        return true;
    }
    // 직접 불허(`조례로 정하는 것을 용납할 수 없다`·`묵인되어서는 아니 된다`·`용납하지 아니한다`):
    // 명사형과 같은 `DISALLOWANCE_VERBS` 전 집합에 어간 부정·불가능·당위 부정을 대칭 적용한다
    // (#93 validNB r6). 삼중부정(`용납하지 아니할 수 없다`·`허용할 수 없지는 아니하다`·
    // `용납되어서는 아니 되는 것은 아니다`)은 위임 허용이므로 억제하지 않는다.
    for verb in DISALLOWANCE_VERBS {
        for vstem in ["하지", "되지"] {
            let stem = format!("{verb}{vstem}");
            if let Some(pos) = rest.find(&stem) {
                let after_ji = &rest[pos + stem.len()..];
                let after_aux = after_ji
                    .strip_prefix('는')
                    .or_else(|| after_ji.strip_prefix('도'))
                    .unwrap_or(after_ji)
                    .trim_start();
                for neg1 in ["아니", "않", "못"] {
                    if let Some(after_neg1) = after_aux.strip_prefix(neg1) {
                        if is_neg2_after_stem(after_neg1) {
                            return false;
                        }
                        return !between_breaks_prohib_target(&rest[..pos]);
                    }
                }
            }
        }
    }
    for verb in DISALLOWANCE_VERBS {
        for mstem in [
            "할 수 없",
            "할수 없",
            "할 수는 없",
            "할수는 없",
            "할 수도 없",
            "할수도 없",
            "될 수 없",
            "될수 없",
            "될 수는 없",
            "될수는 없",
            "될 수도 없",
            "될수도 없",
        ] {
            let stem = format!("{verb}{mstem}");
            if let Some(pos) = rest.find(&stem) {
                let after_eop = &rest[pos + stem.len()..];
                if is_eop_neg2(after_eop) {
                    return false;
                }
                return !between_breaks_prohib_target(&rest[..pos]);
            }
        }
    }
    for verb in DISALLOWANCE_VERBS {
        for dstem in [
            "하여서는",
            "하여서도",
            "해서는",
            "해서도",
            "되어서는",
            "되어서도",
            "돼서는",
            "돼서도",
        ] {
            let stem = format!("{verb}{dstem}");
            if let Some(pos) = rest.find(&stem) {
                let r = rest[pos + stem.len()..].trim_start();
                if starts_with_neg_an(r) {
                    let neg2 = ["되는 것은", "되는 것도", "되는 것이", "된 것은"]
                        .iter()
                        .any(|k| {
                            r.find(k)
                                .is_some_and(|i| starts_with_neg_an(r[i + k.len()..].trim_start()))
                        });
                    if neg2 {
                        return false;
                    }
                    return !between_breaks_prohib_target(&rest[..pos]);
                }
            }
        }
    }
    for p in [
        "할 수 없",
        "할 수없",
        "할수 없",
        "할수없",
        "할 수는 없",
        "할수는 없",
        "수 없",
        "수없",
    ] {
        if let Some(after_eop) = rest.strip_prefix(p) {
            return !is_eop_neg2(after_eop);
        }
    }
    for p in ["하지 못", "하지못", "못"] {
        if let Some(after_mot) = rest.strip_prefix(p) {
            if is_neg2_after_stem(after_mot) {
                return false;
            }
            if after_mot.starts_with("한다")
                || after_mot.starts_with("함")
                || after_mot.starts_with("하는")
            {
                return true;
            }
        }
    }
    [
        "아니 된다",
        "아니된다",
        "안 된다",
        "안된다",
        "않는다",
        "불가",
    ]
    .iter()
    .any(|w| rest.starts_with(w))
}

pub fn deleg_atoms(args: &[&str], refs: &[&str]) -> Vec<String> {
    let mut out = vec![];
    for a in args {
        let t = unref(a, refs);
        let jeongha = t.contains("정하") || t.contains("정한") || t.contains("정할");
        if !jeongha && !t.contains("고시하는") {
            continue; // 빠른 거르기: 식이 맞으려면 "정하…"·"정한"·"정할…" 또는 "고시하는" 이 있어야 한다 (#579, #93)
        }
        if jeongha {
            for m in rx().deleg.captures_all(&t) {
                let m0 = m.get(0).unwrap();
                if ord_deleg_prohibited(&t[m0.end()..]) {
                    continue;
                }
                let mut rem = m.get(1).unwrap().as_str();
                while let Some(tm) = rx().deleg_tok.captures(rem) {
                    let g = tm.get(1).unwrap().as_str();
                    rem = &rem[tm.get(0).unwrap().end()..];
                    if g.ends_with("규칙") {
                        continue; // 자치규칙·기타 규칙(level 6) 위임 원자는 범위 외이므로 건너뛴다 (#93)
                    }
                    let k = if g.ends_with("부령") {
                        "부령"
                    } else if g.ends_with("조례") {
                        "조례"
                    } else {
                        g
                    };
                    out.push(format!("위임:{k}"));
                }
            }
        }
        if t.contains("고시하는") && rx().deleg_notice.is_match(&t) {
            out.push("위임:고시".to_string());
        }
    }
    sorted_set(out)
}

pub fn family_key(name: &str) -> String {
    let n = norm(name);
    for suf in ["시행규칙", "시행령"] {
        if let Some(x) = n.strip_suffix(suf) {
            // `시행령`·`시행규칙` 단독 이름을 빼면 빈 글자가 된다: 가족 열쇠는 이름 그대로 둔다 (#821).
            if !x.is_empty() {
                return x.to_string();
            }
        }
    }
    n
}

const LEVEL: &[(&str, i64)] = &[
    ("헌법", 0),
    ("법률", 1),
    ("대통령령", 2),
    ("총리령", 3),
    ("부령", 3),
    ("대법원규칙", 3),
    ("국회규칙", 3),
    ("헌법재판소규칙", 3),
    ("중앙선거관리위원회규칙", 3),
    ("감사원규칙", 3),
    ("훈령", 4),
    ("예규", 4),
    ("고시", 4),
    ("공고", 4),
    ("지침", 4),
    ("조례", 5),
    ("규칙", 6),
];
/// `sorted(LEVEL, key=len, reverse=True)` (파이썬이 낸 순서 그대로)
const LEVEL_LONGEST_FIRST: &[&str] = &[
    "중앙선거관리위원회규칙",
    "헌법재판소규칙",
    "대법원규칙",
    "감사원규칙",
    "대통령령",
    "국회규칙",
    "총리령",
    "헌법",
    "법률",
    "부령",
    "훈령",
    "예규",
    "고시",
    "공고",
    "지침",
    "조례",
    "규칙",
];

fn level_get(k: &str) -> Option<i64> {
    LEVEL.iter().find(|(x, _)| *x == k).map(|(_, v)| *v)
}

/// `level_of(kind, name)`; kind·name 은 None 이면 ""
pub fn level_of(kind: Option<&str>, name: Option<&str>) -> i64 {
    let kd = kind.unwrap_or("");
    let cs: Vec<char> = kd.chars().collect();
    if cs.len() == 5 && cs[0] == 'C' && cs[1..].iter().all(|&c| klaw_xml::py::is_decimal(c)) {
        return if kd == "C0001" { 5 } else { 6 };
    }
    let kt = kd.trim();
    if matches!(
        kt,
        "학칙" | "학교규정" | "학교규칙" | "규정" | "내규" | "세칙" | "요령"
    ) || kt.starts_with("학교")
        || kt.contains("공단")
        || kt.contains("공공기관")
    {
        return 4;
    }
    if let Some(k) = kind {
        if let Some(v) = level_get(k) {
            return v;
        }
    }
    // 종류에 `시행규칙` 이 들어가도 그냥 `규칙` 부분열이 먼저 걸려 자치규칙(6)으로 떨어지지 않게 한다 (#821).
    if kd.contains("시행규칙") {
        return if name.unwrap_or("").contains("조례") {
            6
        } else {
            3
        };
    }
    if kd.contains("시행령") {
        return if name.unwrap_or("").contains("조례") {
            6
        } else {
            2
        };
    }
    for k in LEVEL_LONGEST_FIRST {
        if kd.contains(k) {
            return level_get(k).unwrap();
        }
    }
    let n = name.unwrap_or("");
    if n.ends_with("시행령") {
        return if n.contains("조례") { 6 } else { 2 };
    }
    if n.ends_with("시행규칙") {
        return if n.contains("조례") { 6 } else { 3 };
    }
    if n.ends_with("조례") {
        return 5;
    }
    1
}

fn sec_name_of(k: i128) -> &'static str {
    match k {
        1 => "주문",
        2 => "판결요지",
        3 => "결정요지",
        4 => "재결요지",
        5 => "회답",
        6 => "별표",
        7 => "서식",
        8 => "부록",
        9 => "구조문",
        10 => "신조문",
        11 => "삼단비교",
        12 => "위임정보",
        13 => "관련법령",
        14 => "체계도",
        15 => "용어정의",
        16 => "용어연계",
        17 => "목록",
        18 => "판시사항",
        19 => "이유",
        20 => "전문",
        _ => "",
    }
}

fn format_sec_label(sec: &str, n: i128) -> String {
    use num_integer::Integer;
    if n == 0 {
        return sec.to_string();
    }
    let (q, r) = n.div_mod_floor(&1000);
    if q == 0 {
        format!("{sec} {r}")
    } else if r != 0 {
        format!("{sec} {q}의{r}")
    } else {
        format!("{sec} {q}")
    }
}

fn ksem_nonneg_int(v: &Value, k: &str) -> R<i128> {
    let n = match v {
        Value::Number(num) => num
            .to_string()
            .parse::<i128>()
            .map_err(|_| format!("TypeError: '{k}' not an int: {num}"))?,
        _ => return Err(format!("TypeError: '{k}' not an int: {}", type_name(v))),
    };
    if n < 0 {
        return Err(format!("ValueError: '{k}' is negative: {n}"));
    }
    Ok(n)
}

/// `klaw-norm::rec::ksem_label` 과 동일한 구조화 섹션(`1..=20`) 및 조문 라벨 표기 (#4, #97).
pub fn ksem_label(r: &Value) -> R<String> {
    use num_integer::Integer;
    let art = ksem_nonneg_int(req(r, "art")?, "art")?;
    let para = match r.get("para") {
        None => 0,
        Some(p) => ksem_nonneg_int(p, "para")?,
    };
    let item = match r.get("item") {
        None | Some(Value::Null) => 0,
        Some(it) => ksem_nonneg_int(it, "item")?,
    };
    if art >= 100_000_000 {
        let sec = sec_name_of(art / 100_000_000);
        if !sec.is_empty() {
            let mut out = format_sec_label(sec, art % 100_000_000);
            if para > 0 {
                out.push_str(&format!(" 문단 {para}"));
            }
            return Ok(out);
        }
    }
    let (q, r_art) = art.div_mod_floor(&1000);
    let mut out = format!("제{q}조");
    if r_art != 0 {
        out.push_str(&format!("의{r_art}"));
    }
    if para > 0 {
        out.push_str(&format!(" 제{para}항"));
    }
    if item > 0 {
        let (iq, ir) = item.div_mod_floor(&1000);
        if ir != 0 {
            out.push_str(&format!(" 제{iq}호의{ir}"));
        } else {
            out.push_str(&format!(" 제{iq}호"));
        }
    }
    Ok(out)
}

/// f-string 에 넣은 값 (정수·글)
pub fn py_str(v: &Value) -> String {
    match v {
        Value::String(x) => x.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::ksem_label;
    use serde_json::{json, Value};

    const CANON_SECS: [(i64, &str); 20] = [
        (1, "주문"),
        (2, "판결요지"),
        (3, "결정요지"),
        (4, "재결요지"),
        (5, "회답"),
        (6, "별표"),
        (7, "서식"),
        (8, "부록"),
        (9, "구조문"),
        (10, "신조문"),
        (11, "삼단비교"),
        (12, "위임정보"),
        (13, "관련법령"),
        (14, "체계도"),
        (15, "용어정의"),
        (16, "용어연계"),
        (17, "목록"),
        (18, "판시사항"),
        (19, "이유"),
        (20, "전문"),
    ];

    #[test]
    fn m2s1_ksem_label_syncs_sections_1_to_18_and_fallbacks() {
        for (k, expected) in CANON_SECS {
            let base = k * 100_000_000;
            assert_eq!(ksem_label(&json!({ "art": base })).unwrap(), expected);
            assert_eq!(
                ksem_label(&json!({ "art": base, "para": 2, "item": Value::Null })).unwrap(),
                format!("{expected} 문단 2")
            );
            assert_eq!(
                ksem_label(&json!({ "art": base + 1 })).unwrap(),
                format!("{expected} 1")
            );
            assert_eq!(
                ksem_label(&json!({ "art": base + 1000 })).unwrap(),
                format!("{expected} 1")
            );
            assert_eq!(
                ksem_label(&json!({ "art": base + 1002, "para": 3 })).unwrap(),
                format!("{expected} 1의2 문단 3")
            );
        }
        assert_eq!(
            ksem_label(&json!({ "art": 2_099_999_999i64, "para": 4, "item": 3000 })).unwrap(),
            "전문 99999의999 문단 4"
        );
        assert_eq!(
            ksem_label(&json!({ "art": 2_100_000_000i64, "para": 1 })).unwrap(),
            "제2100000조 제1항"
        );
        assert_eq!(
            ksem_label(&json!({ "art": 9_900_000_000i64 })).unwrap(),
            "제9900000조"
        );
        assert_eq!(
            ksem_label(&json!({ "art": 19_000_000_000i64 })).unwrap(),
            "제19000000조"
        );
        assert_eq!(
            ksem_label(&json!({ "art": 99_999_000i64 })).unwrap(),
            "제99999조"
        );
        assert_eq!(
            ksem_label(&json!({ "art": 1002, "para": 1, "item": 2003 })).unwrap(),
            "제1조의2 제1항 제2호의3"
        );
    }

    #[test]
    fn m2s1_ksem_label_rejects_missing_negative_and_non_integer_fields() {
        assert!(ksem_label(&json!({})).is_err());
        for bad in [
            json!({ "art": -1000 }),
            json!({ "art": true }),
            json!({ "art": "1000" }),
            json!({ "art": 1000.5 }),
            json!({ "art": 1_800_000_000i64, "para": -1 }),
            json!({ "art": 1_800_000_000i64, "para": "1" }),
            json!({ "art": 1_800_000_000i64, "para": true }),
            json!({ "art": 1_800_000_000i64, "para": Value::Null }),
            json!({ "art": 1_800_000_000i64, "item": -1000 }),
            json!({ "art": 1_800_000_000i64, "item": "깨진호" }),
            json!({ "art": 1_800_000_000i64, "item": false }),
            json!({ "art": 1_900_000_000i64, "para": -1 }),
            json!({ "art": 1_900_000_000i64, "para": "1" }),
            json!({ "art": 2_000_000_000i64, "item": -1 }),
            json!({ "art": 2_000_000_000i64, "item": "1000" }),
        ] {
            assert!(ksem_label(&bad).is_err(), "expected Err for {bad}");
        }
    }
}
