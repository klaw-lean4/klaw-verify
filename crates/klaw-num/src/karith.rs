//! `ksem/karith.py` (산술 IR) 와 그것이 쓰는 `ksem/ktax.py` 의 `krw`, `NUMK`.
//! 식 트리는 JSON 리스트 그대로다: ["num", 분자, 분모, 단위], ["var", 이름], [op, a, b].

use crate::frac::Frac;
use crate::json::J;
use crate::pyre::{rm_ws, split_ws, strip, Re};
use crate::re;
use klaw_xml::py::isdigit;
use num_bigint::BigInt;
use num_integer::Integer;
use num_traits::{One, Signed, Zero};

// ------------------------------------------------------------ ktax.krw
pub const NUMK: &str = r"\d[\d,.]*\s?(?:[조억천백십만]\s?(?:\d[\d,.]*\s?)?)*";

fn small_unit(c: char) -> Option<i64> {
    match c {
        '천' => Some(1000),
        '백' => Some(100),
        '십' => Some(10),
        _ => None,
    }
}

/// ktax._small: 실패는 Err (파이썬 ValueError)
///
/// #754: 작은 단위는 내림차순으로 한 번씩만 온다(`1천2백3십4`). 예전에는 같은 단위의 반복을
/// 그대로 더해 `1십2십`=30, `1천1천`=2000 처럼 자리 순서가 깨진 금액이 정상 금액으로 통과했다.
fn small(t: &str) -> Result<Frac, ()> {
    let mut v = Frac::zero();
    let mut num = String::new();
    let mut last: Option<i64> = None;
    for ch in t.chars() {
        if isdigit(ch.encode_utf8(&mut [0; 4])) || ch == '.' {
            num.push(ch);
        } else if let Some(u) = small_unit(ch) {
            if last.is_some_and(|l| u >= l) {
                return Err(());
            }
            let f = if num.is_empty() {
                Frac::from_i64(1)
            } else {
                Frac::parse(&num).ok_or(())?
            };
            v = v.add(&f.mul_i(u));
            num.clear();
            last = Some(u);
        } else {
            return Err(());
        }
    }
    if !num.is_empty() {
        v = v.add(&Frac::parse(&num).ok_or(())?);
    }
    Ok(v)
}

/// 쉼표는 세 자리 묶음 사이에만 온다(#754). `1,2,3`·`,만`·`1,` 같은 표기는 읽지 않는다.
///
/// 검사는 숫자 구간 단위로만 한다(#754 재리뷰). 예전에는 단위까지 붙은 전체
/// 문자열을 쉼표로 쪼개 `1,000만원`·`1억2,000만원` 같은 정상 금액을 거부했다.
pub(crate) fn uncomma(s: &str) -> Result<String, ()> {
    let is_digit = |c: char| klaw_xml::py::decimal_value(c).is_some();
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if is_digit(c) || c == ',' {
            // 숫자·쉼표 구간 하나를 통째로 검사한다. 구간 뒤의 단위·소수점은
            // 쉼표 묶음 검사에 끼지 않는다.
            let start = i;
            while i < chars.len() && (is_digit(chars[i]) || chars[i] == ',') {
                i += 1;
            }
            let run: String = chars[start..i].iter().collect();
            if run.contains(',') {
                let parts: Vec<&str> = run.split(',').collect();
                let width = |p: &str| p.chars().count();
                if !(1..=3).contains(&width(parts[0])) || parts[1..].iter().any(|p| width(p) != 3) {
                    return Err(());
                }
            }
            out.extend(run.chars().filter(|&c| c != ','));
            // 소수부에는 쉼표가 올 수 없다. 뒤따르는 쉼표는 다음 구간에서
            // 빈 첫 묶음으로 걸린다.
            if i < chars.len() && chars[i] == '.' {
                out.push('.');
                i += 1;
                while i < chars.len() && is_digit(chars[i]) {
                    out.push(chars[i]);
                    i += 1;
                }
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    Ok(out)
}

/// ktax.krw: 한국어 금액 → 원(정수). 정수가 아니거나 읽지 못하면 Err (ValueError)
pub fn krw(s: &str) -> Result<BigInt, ()> {
    let mut s: String = uncomma(
        &s.chars()
            .filter(|&c| !klaw_xml::py::is_space(c))
            .collect::<String>(),
    )?;
    // 빈 금액은 0 이 아니다(#754).
    if s.is_empty() {
        return Err(());
    }
    let mut total = Frac::zero();
    for (unit, p) in [("조", 12usize), ("억", 8), ("만", 4)] {
        if let Some(k) = s.find(unit) {
            let head = s[..k].to_string();
            let rest = s[k + unit.len()..].to_string();
            let h = if head.is_empty() {
                Frac::from_i64(1)
            } else {
                small(&head)?
            };
            total = total.add(&h.mul(&Frac::int(num_traits::pow(BigInt::from(10), p))));
            s = rest;
        }
    }
    if !s.is_empty() {
        total = total.add(&small(&s)?);
    }
    if !total.d.is_one() {
        return Err(());
    }
    Ok(total.n)
}

// ------------------------------------------------------------ 식 트리
#[derive(Clone, Debug, PartialEq)]
pub enum E {
    Num(BigInt, BigInt, &'static str),
    Var(String),
    Bin(&'static str, Box<E>, Box<E>),
}

impl E {
    pub fn to_j(&self) -> J {
        match self {
            E::Num(n, d, u) => J::Arr(vec![
                J::s("num"),
                J::Int(n.clone()),
                J::Int(d.clone()),
                J::s(u),
            ]),
            E::Var(v) => J::Arr(vec![J::s("var"), J::s(v)]),
            E::Bin(op, a, b) => J::Arr(vec![J::s(op), a.to_j(), b.to_j()]),
        }
    }
    /// #754: 모르는 단위를 빈 단위로 바꾸지 않고, 여분·부족한 원소와 분모 0 을 받지 않는다.
    pub fn from_j(j: &J) -> Option<E> {
        let xs = match j {
            J::Arr(xs) => xs,
            _ => return None,
        };
        let tag = match xs.first() {
            Some(J::Str(s)) => s.as_str(),
            _ => return None,
        };
        match tag {
            "num" => {
                if xs.len() != 4 {
                    return None;
                }
                let u = match &xs[3] {
                    J::Str(s) if s == "won" => "won",
                    J::Str(s) if s == "rate" => "rate",
                    J::Str(s) if s.is_empty() => "",
                    _ => return None,
                };
                // #817: 음수 분모와 약분되지 않은 분수는 받지 않는다(E::Num 은 기약분수만 갖는다).
                match (&xs[1], &xs[2]) {
                    (J::Int(n), J::Int(d)) if d.is_positive() && n.gcd(d).is_one() => {
                        Some(E::Num(n.clone(), d.clone(), u))
                    }
                    _ => None,
                }
            }
            "var" => {
                if xs.len() != 2 {
                    return None;
                }
                match &xs[1] {
                    // #817: 빈 변수 이름은 받지 않는다.
                    J::Str(s) if !s.trim().is_empty() => Some(E::Var(s.clone())),
                    _ => None,
                }
            }
            op => {
                if xs.len() != 3 {
                    return None;
                }
                let op = OPNAMES.iter().find(|o| **o == op)?;
                Some(E::Bin(
                    op,
                    Box::new(E::from_j(&xs[1])?),
                    Box::new(E::from_j(&xs[2])?),
                ))
            }
        }
    }
}

const OPNAMES: [&str; 6] = ["add", "sub", "mul", "div", "min", "max"];

/// 식 트리 깊이 상한 (#910). 괄호·단항 부호·연산 사슬이 만드는 나무의 재귀(Drop·직렬화·변수 훑기)가
/// 스택을 넘지 않도록 파싱 단계에서 거부한다.
const MAX_EXPR_DEPTH: usize = 256;

/// 식 트리 노드 수 상한 (#910). 깊이 상한만으로는 `⟦E(k-1)⟧+⟦E(k-1)⟧` 를 쌓아
/// 깊이는 얕은 채 노드 수가 지수로 불어나는 복제를 막지 못한다. 참조를 복제하기 전에
/// (깊이, 노드 수)를 재고, 연산으로 합칠 때 누적 노드 수가 상한을 넘으면 거부한다.
const MAX_EXPR_NODES: usize = 10_000;

/// (깊이, 노드 수)를 상한에서 끊어 반복으로 잰다. 깊은 외부 트리에서도 재귀하지 않는다.
fn e_size(e: &E) -> (usize, usize) {
    let mut depth = 0usize;
    let mut nodes = 0usize;
    let mut stack: Vec<(&E, usize)> = vec![(e, 1)];
    while let Some((cur, d)) = stack.pop() {
        depth = depth.max(d);
        nodes += 1;
        if depth > MAX_EXPR_DEPTH || nodes > MAX_EXPR_NODES {
            return (depth, nodes);
        }
        if let E::Bin(_, a, b) = cur {
            stack.push((a, d + 1));
            stack.push((b, d + 1));
        }
    }
    (depth, nodes)
}

fn num(q: Frac, unit: &'static str) -> E {
    E::Num(q.n, q.d, unit)
}

/// exprs 의 한 칸: (트리 또는 None, 이유 또는 None)
pub type Parsed = (Option<E>, Option<String>);

pub const RATE_TOK: &str = r"(?:\d[\d,]*\s*[십백천만]?|[십백천만])\s*분\s*의\s*\d+(?:\.\d+)?|\d+(?:\.\d+)?\s*(?:퍼센트|%|％)";
fn num_tok() -> String {
    // #867: `만원` 처럼 숫자 없이 단위만 붙은 금액도 숫자 토큰으로 읽는다(number("만원")=10000원).
    format!(
        r"(?:{}|[십백천만조억]+\s*원|{}\s*원|\d+(?:\.\d+)?(?![\d,.]))",
        RATE_TOK, NUMK
    )
}

re!(
    split_rx,
    r"([＋+×Ｘ*÷/()（）\[\]{}]|(?<=\S)\s*[－−]\s*(?=\S)|(?<=\S)\s*-\s+(?=\S)|(?<=[A-Za-z)\]}）⟧])\s*-\s*(?=[A-Za-z(\[{（⟦])|(?<=[가-힣)\]}）⟧])\s*-\s*(?=[가-힣0-9(\[{（⟦])|(?<=\S)\s+-\s*(?=\S)|^\s*[-－−]|\s[xX]\s)"
);
re!(eref, r"⟦E(\d+)⟧");
re!(eref_end, r"⟦E(\d+)⟧$");
// tokens 는 NUM_TOK 를 fullmatch 로만 쓴다. 끝의 `(?![\d,.])` 는 문자열 끝에서 늘 참이므로 떼어 regex 크레이트(선형)로 돌린다
// (NUMK 의 겹친 반복이 fancy-regex 역추적에서 지수 시간이 들지 않게)
re!(num_tok_rx, num_tok().replace(r"(?![\d,.])", ""));
re!(
    rate_full,
    r"(\d[\d,]*[십백천만]?|[십백천만])분의(\d+(?:\.\d+)?)"
);
re!(pct_full, r"(\d+(?:\.\d+)?)(?:퍼센트|%|％)");
re!(won_full, r"(.+)원");
re!(eq_sign, r"[=＝]");
re!(layout_rx, r"[┌┐└┘├┤│─]");
re!(cap_letter, r"[A-Z]");
re!(numish, r"[\d.,%]+");
re!(dot_end, r"\d\.$");
re!(unwrap1, r"(?<=[가-힣])│\s*│(?=[가-힣])");
re!(unwrap2, r"\s*│\s*│\s*");
re!(arith_sent, r"(?:한다|말한다|본다|같다|이다)\s*$");
re!(arith_op, r"[＋+×÷Ｘ]");
re!(
    arith_minus,
    r"(?<=\S)\s*[－−]\s*(?=\S)|(?<=\S)\s+-\s+(?=\S)|(?<=[가-힣)\]}）⟧])-(?=[가-힣0-9(\[{（⟦])|(?<=[A-Za-z)\]}）⟧])-(?=[A-Za-z(\[{（⟦])"
);
re!(
    legend_rx,
    r"^\s*([A-Za-z][A-Za-z0-9]{0,2})\s*[:：]\s*(.+?)\s*$"
);
re!(eq_rx, r"^\s*([^=＝:：]{1,60}?)\s*[=＝]\s*(.+)$");
re!(box_rx, r"(?s)┌.*?┘");
re!(box_split, r"(?=[│├])");
re!(corner_tail, r"[└┘]─.*$");
re!(frac_line, r"[\s─]*─{3,}[\s─┤]*");

pub fn name_of(t: &str) -> String {
    strip(&eref().sub(t, "")).to_string()
}

/// karith.number
pub fn number(s: &str) -> Option<E> {
    let s = rm_ws(s);
    if let Some(m) = rate_full().fullmatch(&s) {
        let d = krw(m.gs(1)).ok()?; // 그룹 꼴상 늘 읽힌다
        if d.is_zero() {
            return None;
        }
        let q = Frac::parse(m.gs(2))?.div(&Frac::int(d));
        return Some(num(q, "rate"));
    }
    if let Some(m) = pct_full().fullmatch(&s) {
        let q = Frac::parse(m.gs(1))?.div(&Frac::from_i64(100));
        return Some(num(q, "rate"));
    }
    if let Some(m) = won_full().fullmatch(&s) {
        return krw(m.gs(1)).ok().map(|v| E::Num(v, BigInt::one(), "won"));
    }
    Frac::parse(&s).map(|q| num(q, ""))
}

#[derive(Clone, Debug)]
pub enum Tok {
    Lp(String),
    Rp(String),
    Op(&'static str),
    Ref(BigInt),
    Val(E),
}

fn op_of(t: &str) -> &'static str {
    match t {
        "＋" | "+" => "+",
        "－" | "-" | "−" => "-",
        "×" | "x" | "X" | "Ｘ" | "*" => "*",
        "÷" | "/" => "/",
        _ => panic!("KeyError: {}", t),
    }
}

/// `re.split` (잡는 그룹 하나): [조각, 구분자, 조각, …]
fn split_keep<'t>(r: &Re, s: &'t str) -> Vec<&'t str> {
    let mut out = Vec::new();
    let mut last = 0;
    for c in r.finditer(s) {
        out.push(&s[last..c.start()]);
        out.push(c.gs(1));
        last = c.end();
    }
    out.push(&s[last..]);
    out
}

/// 이름 조각을 변수 토큰으로. 읽을 것이 없으면 `operand` 오류.
fn push_name(out: &mut Vec<Tok>, name: &str) -> Result<(), &'static str> {
    let v = name_of(strip(name));
    if v.is_empty() {
        return Err("operand");
    }
    out.push(Tok::Val(E::Var(v)));
    Ok(())
}

/// karith.tokens
pub fn tokens(s: &str) -> Option<Vec<Tok>> {
    tokens_ex(s, None).ok()
}

/// #754: 식 가운데 박힌 `⟦E0⟧` 를 지우지 않고 참조 토큰으로 남긴다. 예전에는 `name_of` 가 지워
/// `금액⟦E0⟧+1` 이 `금액+1` 로 파싱되어 참조 실패가 변수명으로 접혔다.
/// `exprs` 를 주면 참조가 범위 밖이거나 실패한 식일 때 `ref` 오류로 돌려준다.
pub fn tokens_ex(s: &str, exprs: Option<&[Parsed]>) -> Result<Vec<Tok>, &'static str> {
    let mut out = Vec::new();
    for (i, part) in split_keep(split_rx(), s).into_iter().enumerate() {
        if i % 2 == 1 {
            let t = strip(part);
            // 파이썬: t in "(（[{" 는 부분 문자열 검사다
            if "(（[{".contains(t) {
                out.push(Tok::Lp(t.to_string()));
            } else if ")）]}".contains(t) {
                out.push(Tok::Rp(t.to_string()));
            } else {
                out.push(Tok::Op(op_of(t)));
            }
            continue;
        }
        let t = strip(part);
        if t.is_empty() {
            continue;
        }
        if let Some(r) = eref().fullmatch(t) {
            let k = crate::frac::dec_int(r.gs(1));
            out.push(Tok::Ref(k));
        } else if num_tok_rx().is_full(t) {
            out.push(Tok::Val(number(t).ok_or("token")?));
        } else if eq_sign().is_search(t) {
            return Err("token");
        } else if t.chars().any(|c| c.is_ascii_digit())
            && t.chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '_' | '%'))
        {
            // #867: `1.2.3`·`1,2,3` 같은 깨진 숫자 토큰을 변수명으로 승격하지 않는다.
            return Err("token");
        } else if eref().is_search(t) {
            let mut last = 0;
            for r in eref().finditer(t) {
                if !strip(&t[last..r.start()]).is_empty() {
                    push_name(&mut out, &t[last..r.start()])?;
                }
                out.push(Tok::Ref(crate::frac::dec_int(r.gs(1))));
                last = r.end();
            }
            if !strip(&t[last..]).is_empty() {
                push_name(&mut out, &t[last..])?;
            }
        } else {
            push_name(&mut out, t)?;
        }
    }
    if let Some(exprs) = exprs {
        for tk in &out {
            if let Tok::Ref(k) = tk {
                let k = num_traits::ToPrimitive::to_usize(k).unwrap_or(usize::MAX);
                if k >= exprs.len() || exprs[k].0.is_none() {
                    return Err("ref");
                }
            }
        }
    }
    Ok(out)
}

pub fn tok_j(t: &Tok) -> J {
    match t {
        Tok::Lp(s) => J::Arr(vec![J::s("lp"), J::s(s)]),
        Tok::Rp(s) => J::Arr(vec![J::s("rp"), J::s(s)]),
        Tok::Op(s) => J::Arr(vec![J::s("op"), J::s(s)]),
        Tok::Ref(v) => J::Arr(vec![J::s("ref"), J::Int(v.clone())]),
        Tok::Val(e) => J::Arr(vec![J::s("val"), e.to_j()]),
    }
}

fn pair(s: &str) -> u8 {
    match s {
        "(" | "（" | ")" | "）" => 0,
        "[" | "]" => 1,
        "{" | "}" => 2,
        _ => panic!("KeyError: {}", s),
    }
}

struct P<'a> {
    ts: &'a [Tok],
    pos: usize,
    exprs: &'a [Parsed],
    nest: usize,
    /// exprs[k] 의 (깊이, 노드 수) 캐시. 같은 참조를 거듭 재지 않는다.
    sizes: Vec<Option<(usize, usize)>>,
}

impl<'a> P<'a> {
    fn peek(&self) -> Option<&'a Tok> {
        self.ts.get(self.pos)
    }
    fn peek_op(&self) -> Option<&'static str> {
        match self.peek() {
            Some(Tok::Op(o)) => Some(*o),
            _ => None,
        }
    }
    fn atom(&mut self) -> Result<(E, usize, usize), &'static str> {
        match self.peek() {
            Some(Tok::Lp(v)) => {
                self.pos += 1;
                if self.nest >= MAX_EXPR_DEPTH {
                    return Err("depth");
                }
                self.nest += 1;
                let r = self.add();
                self.nest -= 1;
                let (e, d, n) = r?;
                match self.peek() {
                    Some(Tok::Rp(v2)) if pair(v) == pair(v2) => {}
                    _ => return Err("paren"),
                }
                self.pos += 1;
                Ok((e, d, n))
            }
            Some(Tok::Val(v)) => {
                self.pos += 1;
                Ok((v.clone(), 1, 1))
            }
            Some(Tok::Ref(v)) => {
                self.pos += 1;
                let k = num_traits::ToPrimitive::to_usize(v).unwrap_or(usize::MAX);
                if k >= self.exprs.len() || self.exprs[k].0.is_none() {
                    return Err("ref");
                }
                let (d, n) = match self.sizes[k] {
                    Some(sz) => sz,
                    None => {
                        let sz = e_size(self.exprs[k].0.as_ref().unwrap());
                        self.sizes[k] = Some(sz);
                        sz
                    }
                };
                if d > MAX_EXPR_DEPTH || n > MAX_EXPR_NODES {
                    return Err("depth");
                }
                Ok((self.exprs[k].0.clone().unwrap(), d, n))
            }
            Some(Tok::Op("-")) => {
                self.pos += 1;
                if self.nest >= MAX_EXPR_DEPTH {
                    return Err("depth");
                }
                self.nest += 1;
                let r = self.atom();
                self.nest -= 1;
                let (a, da, na) = r?;
                if da + 1 > MAX_EXPR_DEPTH || na + 2 > MAX_EXPR_NODES {
                    return Err("depth");
                }
                Ok((
                    E::Bin(
                        "sub",
                        Box::new(E::Num(BigInt::zero(), BigInt::one(), "")),
                        Box::new(a),
                    ),
                    da + 1,
                    na + 2,
                ))
            }
            _ => Err("operand"),
        }
    }
    fn mul(&mut self) -> Result<(E, usize, usize), &'static str> {
        let (mut e, mut d, mut n) = self.atom()?;
        while let Some(op @ ("*" | "/")) = self.peek_op() {
            self.pos += 1;
            let (b, db, nb) = self.atom()?;
            let nd = d.max(db) + 1;
            let nn = n + nb + 1;
            if nd > MAX_EXPR_DEPTH || nn > MAX_EXPR_NODES {
                return Err("depth");
            }
            e = E::Bin(
                if op == "*" { "mul" } else { "div" },
                Box::new(e),
                Box::new(b),
            );
            d = nd;
            n = nn;
        }
        Ok((e, d, n))
    }
    fn add(&mut self) -> Result<(E, usize, usize), &'static str> {
        let (mut e, mut d, mut n) = self.mul()?;
        while let Some(op @ ("+" | "-")) = self.peek_op() {
            self.pos += 1;
            let (b, db, nb) = self.mul()?;
            let nd = d.max(db) + 1;
            let nn = n + nb + 1;
            if nd > MAX_EXPR_DEPTH || nn > MAX_EXPR_NODES {
                return Err("depth");
            }
            e = E::Bin(
                if op == "+" { "add" } else { "sub" },
                Box::new(e),
                Box::new(b),
            );
            d = nd;
            n = nn;
        }
        Ok((e, d, n))
    }
}

/// karith.parse_expr
pub fn parse_expr(s: &str, exprs: &[Parsed], wrap: bool) -> Parsed {
    let s = if wrap { unwrap(s) } else { s.to_string() };
    let fail = |w: &str| (None, Some(w.to_string()));
    if layout_rx().is_search(&s) {
        return fail("layout");
    }
    let ts = match tokens_ex(&s, Some(exprs)) {
        Ok(t) => t,
        Err(w) => return fail(w),
    };
    if !ts.iter().any(|t| matches!(t, Tok::Op(_))) && !ts.iter().any(|t| matches!(t, Tok::Ref(_))) {
        return fail("noOperator");
    }
    let mut p = P {
        ts: &ts,
        pos: 0,
        exprs,
        nest: 0,
        sizes: vec![None; exprs.len()],
    };
    let e = match p.add() {
        Ok((e, _, _)) => e,
        Err(w) => return fail(w),
    };
    if p.pos != ts.len() {
        return fail("trailing");
    }
    if variables(Some(&e)).iter().any(|v| !sane(v)) {
        return fail("layout");
    }
    (Some(e), None)
}

pub fn sane(v: &str) -> bool {
    let w = split_ws(v);
    // #867: 절단된 식 참조의 괄호 문자와 숫자 꼴 전체를 변수 이름으로 받지 않는다.
    if "※○:：─⟦⟧".chars().any(|ch| v.contains(ch)) {
        return false;
    }
    if numish().is_full(v) {
        return false;
    }
    if w.len() > 1 && w.iter().any(|x| cap_letter().is_full(x)) {
        return false;
    }
    if w.len() > 1 && w.iter().filter(|x| numish().is_full(x)).count() >= 1 {
        return false;
    }
    !dot_end().is_search(v)
}

pub fn unwrap(s: &str) -> String {
    let s = unwrap1().sub(s, "");
    unwrap2().sub(&s, " ")
}

pub fn is_arith(body: &str) -> bool {
    if arith_sent().is_search(body) {
        return false;
    }
    if arith_op().is_search(body) {
        return true;
    }
    arith_minus().is_search(body)
}

// ------------------------------------------------------------ 상자 계산식

/// box_lines: None = 칸이 갈린 상자(표)
pub fn box_lines(bx: &str) -> Option<Vec<String>> {
    let mut lines = Vec::new();
    let parts: Vec<&str> = if bx.contains('\n') {
        bx.split('\n').collect()
    } else {
        // re.split(r"(?=[│├])", box): 폭 0 앞보기로 자른다 (0 에서 맞으면 첫 조각은 "")
        let mut v = Vec::new();
        let mut last = 0;
        for (i, c) in bx.char_indices() {
            if c == '│' || c == '├' {
                v.push(&bx[last..i]);
                last = i;
            }
        }
        v.push(&bx[last..]);
        v
    };
    let _ = box_split; // 문서용: 위 손 자르기가 이 패턴이다
    for ln in parts {
        let ln = strip(ln);
        if ln.is_empty() {
            continue;
        }
        if ln.starts_with('├') {
            lines.push("├".to_string());
            continue;
        }
        if !ln.starts_with('│') && !ln.starts_with('┃') {
            // #867: 상자 테두리 줄이 아닌데 `│` 로 시작하지 않는 내용 줄(`- D`)은
            // 조용히 건너뛰지 않고 칸이 갈린 상자처럼 다룬다(이유 `table`).
            // #871 재리뷰: 공백이 섞인 구분선과 굵은 선 `┃` 도 테두리로 본다.
            if ln.chars().all(|c| {
                c.is_whitespace()
                    || matches!(
                        c,
                        '─' | '━'
                            | '┐'
                            | '┘'
                            | '┌'
                            | '└'
                            | '├'
                            | '┤'
                            | '┬'
                            | '┴'
                            | '┼'
                            | '│'
                            | '┃'
                            | '┠'
                            | '┨'
                    )
            }) {
                continue;
            }
            return None;
        }
        let inner0 = corner_tail().sub(ln, "");
        let inner = strip(&inner0).trim_matches(['│', '┃']);
        // #871 재리뷰: 굵은 구분선(`┃━━━┃`)은 식 본문이 아니라 절 구분자다.
        if inner.chars().filter(|c| matches!(c, '━' | '─')).count() >= 3
            && inner
                .chars()
                .all(|c| matches!(c, '━' | '─') || c.is_whitespace())
        {
            lines.push(if inner.contains('━') {
                "├".to_string()
            } else {
                "─".to_string()
            });
            continue;
        }
        if frac_line().is_full(inner) {
            lines.push("─".to_string());
            continue;
        }
        if inner.contains('│') || inner.contains('┃') {
            return None;
        }
        lines.push(strip(inner).to_string());
    }
    Some(lines)
}

pub struct Formula {
    pub name: String,
    pub expr: Option<E>,
    pub text: String,
    pub legend: Vec<(String, String)>,
    pub vars: Vec<String>,
    pub reason: Option<String>,
}

impl Formula {
    pub fn to_j(&self) -> J {
        J::obj(vec![
            ("name", J::s(&self.name)),
            (
                "expr",
                self.expr.as_ref().map(|e| e.to_j()).unwrap_or(J::Null),
            ),
            ("text", J::s(&self.text)),
            (
                "legend",
                J::Obj(
                    self.legend
                        .iter()
                        .map(|(k, v)| (k.clone(), J::s(v)))
                        .collect(),
                ),
            ),
            ("vars", J::Arr(self.vars.iter().map(|v| J::s(v)).collect())),
            ("reason", J::opt_s(self.reason.as_deref())),
        ])
    }
}

fn legend_set(lg: &mut Vec<(String, String)>, k: &str, v: String) {
    if let Some(x) = lg.iter_mut().find(|(a, _)| a == k) {
        x.1 = v;
    } else {
        lg.push((k.to_string(), v));
    }
}

pub fn formulas(text: &str) -> Vec<Formula> {
    // (자리, 식) — 닫힌 상자와 닫히지 않은 상자를 문서 순서로 섞기 위해 자리를 함께 든다.
    let mut out: Vec<(usize, Formula)> = Vec::new();
    let spans = box_rx().spans(text);
    for (a, b) in &spans {
        let bx = &text[*a..*b];
        if bx.matches('┌').count() > 1 {
            out.push((
                *a,
                Formula {
                    name: String::new(),
                    expr: None,
                    text: crate::pyre::head(bx, 80).to_string(),
                    legend: vec![],
                    vars: vec![],
                    reason: Some("nested".into()),
                },
            ));
            continue;
        }
        let lines = match box_lines(bx) {
            Some(l) => l,
            // #754: 칸이 갈린 상자(표)를 이유 없이 건너뛰지 않는다.
            None => {
                out.push((
                    *a,
                    Formula {
                        name: String::new(),
                        expr: None,
                        text: crate::pyre::head(bx, 80).to_string(),
                        legend: vec![],
                        vars: vec![],
                        reason: Some("table".into()),
                    },
                ));
                continue;
            }
        };
        let mut legend: Vec<(String, String)> = Vec::new();
        let mut last: Option<String> = None;
        // (이름, 본문, 밑줄, 그 식 앞까지의 범례)
        let mut eqs: Vec<(String, String, bool, Vec<(String, String)>)> = Vec::new();
        let mut cur: Option<usize> = None;
        // #817: `비고` 줄과 그 뒤의 연속 줄은 버리지 않고 remark 로 남긴다.
        let mut remarks: Vec<String> = Vec::new();
        let mut in_remark = false;
        for ln in &lines {
            let m = legend_rx().match_at(ln, 0);
            let q = eq_rx().match_at(ln, 0);
            if ln.is_empty() {
                continue;
            }
            if ln == "├" {
                cur = None;
                last = None;
                in_remark = false;
                continue;
            }
            if ln.starts_with("비고") {
                cur = None;
                last = None;
                in_remark = true;
                remarks.push(ln.clone());
                continue;
            }
            if ln == "─" {
                in_remark = false;
                if let Some(c) = cur {
                    eqs[c].2 = true;
                }
                continue;
            }
            if let (Some(m), None) = (&m, &q) {
                in_remark = false;
                let k = m.gs(1).to_string();
                legend_set(&mut legend, &k, m.gs(2).to_string());
                last = Some(k);
                cur = None;
            } else if let Some(q) = &q {
                in_remark = false;
                // #754: 범례는 그 식 앞에 선 것만 붙인다(뒤에 선 범례가 소급하지 않는다).
                eqs.push((
                    strip(q.gs(1)).to_string(),
                    strip(q.gs(2)).to_string(),
                    false,
                    legend.clone(),
                ));
                cur = Some(eqs.len() - 1);
                last = None;
            } else if in_remark {
                remarks.push(ln.clone());
            } else if let Some(c) = cur {
                eqs[c].1.push(' ');
                eqs[c].1.push_str(ln);
            } else if let Some(k) = &last {
                let x = legend.iter_mut().find(|(a, _)| a == k).unwrap();
                x.1.push(' ');
                x.1.push_str(ln);
            }
        }
        // #817: 범례만 있거나 빈 상자도 이유 없이 사라지지 않는다.
        if eqs.is_empty() && remarks.is_empty() {
            out.push((
                *a,
                Formula {
                    name: String::new(),
                    expr: None,
                    text: crate::pyre::head(bx, 80).to_string(),
                    legend,
                    vars: vec![],
                    reason: Some("noFormula".into()),
                },
            ));
            continue;
        }
        for (name, rhs, frac, legend) in eqs {
            let (mut e, mut why) = parse_expr(&rhs, &[], true);
            if frac {
                e = None;
                why = Some("fraction".into());
            }
            let vars = match &e {
                Some(e) => {
                    let mut v = variables(Some(e));
                    v.sort();
                    v.dedup();
                    v
                }
                None => vec![],
            };
            out.push((
                *a,
                Formula {
                    name,
                    expr: e,
                    text: rhs,
                    legend,
                    vars,
                    reason: why,
                },
            ));
        }
        if !remarks.is_empty() {
            out.push((
                *a,
                Formula {
                    name: String::new(),
                    expr: None,
                    text: remarks.join(" "),
                    legend: vec![],
                    vars: vec![],
                    reason: Some("remark".into()),
                },
            ));
        }
    }
    // #754: 닫히지 않은 상자(`┌` 는 있는데 `┘` 가 없다)가 아예 보이지 않던 것을 이유와 함께 낸다.
    let mut covered = vec![false; text.len() + 1];
    for (a, b) in &spans {
        for x in covered.iter_mut().take(*b).skip(*a) {
            *x = true;
        }
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut k = 0;
    while k < chars.len() {
        let (pos, c) = chars[k];
        if c == '┌' && !covered[pos] {
            let end = chars[k + 1..]
                .iter()
                .find(|(_, c2)| *c2 == '┌')
                .map(|(p, _)| *p)
                .unwrap_or(text.len());
            out.push((
                pos,
                Formula {
                    name: String::new(),
                    expr: None,
                    text: crate::pyre::head(&text[pos..end], 80).to_string(),
                    legend: vec![],
                    vars: vec![],
                    reason: Some("unclosed".into()),
                },
            ));
            k = chars
                .iter()
                .position(|(p, _)| *p >= end)
                .unwrap_or(chars.len());
            continue;
        }
        k += 1;
    }
    out.sort_by_key(|x| x.0); // 안정 정렬: 같은 자리면 먼저 넣은 것
    out.into_iter().map(|x| x.1).collect()
}

pub fn has_table(text: &str) -> bool {
    box_rx()
        .spans(text)
        .into_iter()
        .any(|(a, b)| box_lines(&text[a..b]).is_none())
}

pub fn variables(e: Option<&E>) -> Vec<String> {
    let mut out = Vec::new();
    fn go(e: &E, out: &mut Vec<String>) {
        match e {
            E::Var(v) => out.push(v.clone()),
            E::Num(..) => {}
            E::Bin(_, a, b) => {
                go(a, out);
                go(b, out);
            }
        }
    }
    if let Some(e) = e {
        go(e, &mut out);
    }
    out
}

// ------------------------------------------------------------ 말로 된 식
fn nump() -> String {
    format!(r"(?P<n>{}|{}\s*원|\d+(?:\.\d+)?)(?![\d.])", RATE_TOK, NUMK)
}

/// 왼쪽 피연산자. #897: `\S+?` 가 한 낱말만 받아 `기준 금액` 의 앞 낱말을 버리지 않도록 두 낱말까지 받는다.
/// 더 길게 받으면 앞 문장의 낱말을 삼키므로 최대 두 낱말만 본다.
const X_OPERAND: &str = r"(?P<x>\S+(?:\s+\S+){0,1}?)";

/// (연산, 뒤집힘, 정규식). 뒤집힘은 숫자가 먼저 나온 `100만원과 산출금액 중 적은 금액` 꼴이다.
fn phrase_rxs() -> &'static Vec<(&'static str, bool, Re)> {
    static R: std::sync::OnceLock<Vec<(&'static str, bool, Re)>> = std::sync::OnceLock::new();
    R.get_or_init(|| {
        let n = nump();
        vec![
            ("mul", false, Re::new(&format!(r"{X_OPERAND}에\s*{n}\s*(?:을|를)\s*곱한\s*(?P<w>금액|값|수)"))),
            ("sub", false, Re::new(&format!(r"{X_OPERAND}에서\s*{n}\s*(?:을|를)\s*(?:뺀|차감한|공제한)\s*(?P<w>금액|값|수)"))),
            ("add", false, Re::new(&format!(r"{X_OPERAND}에\s*{n}\s*(?:을|를)\s*(?:더한|가산한)\s*(?P<w>금액|값|수)"))),
            ("div", false, Re::new(&format!(r"{X_OPERAND}(?:을|를)\s*{n}\s*(?:으로|로)\s*나눈\s*(?P<w>금액|값|수|비율)"))),
            ("max", false, Re::new(&format!(r"{X_OPERAND}(?:와|과|또는)\s*{n}\s*중\s*(?:큰|많은|높은)\s*(?P<w>금액|값|수|것)"))),
            ("min", false, Re::new(&format!(r"{X_OPERAND}(?:와|과|또는)\s*{n}\s*중\s*(?:적은|작은|낮은)\s*(?P<w>금액|값|수|것)"))),
            (
                "mul",
                false,
                Re::new(&format!(
                    r"(?P<x>[^\s의,.;:()\n]+(?:\s+[^\s의,.;:()\n]+){{0,2}})의\s*(?P<n>{})(?![\d.])(?!\s*(?:을|를)?\s*(?:곱|초과|넘|이상|이하|미만|범위|이내))",
                    RATE_TOK
                )),
            ),
            ("max", true, Re::new(&format!(r"{n}\s*(?:와|과|또는)\s*{X_OPERAND}\s*중\s*(?:큰|많은|높은)\s*(?P<w>금액|값|수|것)"))),
            ("min", true, Re::new(&format!(r"{n}\s*(?:와|과|또는)\s*{X_OPERAND}\s*중\s*(?:적은|작은|낮은)\s*(?P<w>금액|값|수|것)"))),
        ]
    })
}

pub struct Calc {
    pub op: &'static str,
    pub expr: E,
    pub text: String,
}

impl Calc {
    pub fn to_j(&self) -> J {
        J::obj(vec![
            ("op", J::s(self.op)),
            ("expr", self.expr.to_j()),
            ("text", J::s(&self.text)),
        ])
    }
}

/// 말로 된 식마다 일치에 꼭 들어가는 글자(갈래마다 하나 이상) (#910). ksem-front 쪽과 같은 거르기다.
const PHRASE_NEED: [&[&[&str]]; 9] = [
    &[&["에"], &["곱한"]],
    &[&["에서"], &["뺀", "차감한", "공제한"]],
    &[&["에"], &["더한", "가산한"]],
    &[&["을", "를"], &["나눈"]],
    &[&["와", "과", "또는"], &["중"], &["큰", "많은", "높은"]],
    &[&["와", "과", "또는"], &["중"], &["적은", "작은", "낮은"]],
    &[&["의"], &["분", "퍼센트", "%", "％"]],
    &[&["와", "과", "또는"], &["중"], &["큰", "많은", "높은"]],
    &[&["와", "과", "또는"], &["중"], &["적은", "작은", "낮은"]],
];

pub fn phrases(s: &str, exprs: &[Parsed]) -> Vec<Calc> {
    let mut out: Vec<(usize, Calc)> = Vec::new();
    let mut taken: Vec<(usize, usize)> = Vec::new();
    // 어느 식이든 숫자가 있어야 맞는다. 없으면 역추적 정규식을 돌리지 않는다.
    if !s.chars().any(|c| klaw_xml::py::decimal_value(c).is_some()) {
        return Vec::new();
    }
    for (pi, (op, flip, rx)) in phrase_rxs().iter().enumerate() {
        if !PHRASE_NEED[pi]
            .iter()
            .all(|alts| alts.iter().any(|a| s.contains(a)))
        {
            continue;
        }
        let (ni, xi) = (rx.idx("n"), rx.idx("x"));
        for m in rx.finditer(s) {
            let (ms, me) = (m.start(), m.end());
            if taken.iter().any(|&(a, b)| a < me && ms < b) {
                continue;
            }
            let n = match number(m.gs(ni)) {
                Some(n) => n,
                None => continue,
            };
            let x = m.gs(xi);
            // #754: 끝에 붙은 `⟦E0⟧` 참조가 범위 밖이거나 참조 식이 실패했으면 이 계산식은 만들지 않는다.
            // 예전에는 앞말을 변수로 대체해 `(금액 × 1/5)` 같은 없는 계산식을 냈다.
            let left = if let Some(r) = eref_end().search(x) {
                let k = num_traits::ToPrimitive::to_usize(&crate::frac::dec_int(r.gs(1)))
                    .unwrap_or(usize::MAX);
                match exprs.get(k).and_then(|p| p.0.clone()) {
                    Some(e) => e,
                    None => continue,
                }
            } else {
                if x.contains('⟦') {
                    continue;
                }
                let nm = name_of(x);
                // #867: `100원에 2를 곱한 금액` 의 왼쪽 숫자 리터럴을 변수로 승격하지 않는다.
                if let Some(num) = number(&nm) {
                    num
                } else {
                    E::Var(nm)
                }
            };
            if left == E::Var(String::new()) {
                continue;
            }
            // #897: `100만원과 산출금액 중 적은 금액` 은 글 순서대로 (100만원, 산출금액) 트리를 만든다.
            let expr = if *flip {
                E::Bin(op, Box::new(n), Box::new(left))
            } else {
                E::Bin(op, Box::new(left), Box::new(n))
            };
            out.push((
                ms,
                Calc {
                    op,
                    expr,
                    text: m.all().to_string(),
                },
            ));
            taken.push((ms, me));
        }
    }
    out.sort_by_key(|x| x.0); // 안정 정렬
    out.into_iter().map(|x| x.1).collect()
}

pub fn show(e: Option<&E>) -> String {
    let e = match e {
        Some(e) => e,
        None => return "?".into(),
    };
    match e {
        E::Num(n, d, u) => {
            if d.is_zero() {
                return "?".into();
            }
            let q = Frac::new(n.clone(), d.clone());
            if *u != "rate" {
                format!("{}{}", q.to_str(), if *u == "won" { "원" } else { "" })
            } else {
                format!("{}%", crate::frac::fmt_g(q.mul_i(100).to_f64()))
            }
        }
        E::Var(v) => v.clone(),
        E::Bin(op, a, b) => {
            let sym = match *op {
                "add" => Some("+"),
                "sub" => Some("-"),
                "mul" => Some("×"),
                "div" => Some("÷"),
                _ => None,
            };
            match sym {
                Some(s) => format!("({} {} {})", show(Some(a)), s, show(Some(b))),
                None => format!("{}({}, {})", op, show(Some(a)), show(Some(b))),
            }
        }
    }
}

/// ksem.arith_of: 절의 산술 (괄호 식, 말로 된 식, 상자 계산식). 없으면 빈 dict.
pub fn arith_of(raw: &str, lexed: &str, arith: &[String]) -> J {
    let mut out = Vec::new();
    let wrap = !has_table(raw);
    let mut exprs: Vec<Parsed> = Vec::new();
    for b in arith {
        let p = parse_expr(b, &exprs, wrap);
        exprs.push(p);
    }
    if !exprs.is_empty() {
        out.push((
            "paren_arith".to_string(),
            J::Arr(
                arith
                    .iter()
                    .zip(&exprs)
                    .map(|(b, (e, why))| {
                        J::obj(vec![
                            ("text", J::s(b)),
                            ("expr", e.as_ref().map(|e| e.to_j()).unwrap_or(J::Null)),
                            ("reason", J::opt_s(why.as_deref())),
                        ])
                    })
                    .collect(),
            ),
        ));
    }
    let calc = phrases(lexed, &exprs);
    if !calc.is_empty() {
        out.push((
            "calc".to_string(),
            J::Arr(calc.iter().map(|c| c.to_j()).collect()),
        ));
    }
    let fs = if raw.contains('┌') {
        formulas(raw)
    } else {
        vec![]
    };
    if !fs.is_empty() {
        out.push((
            "formulas".to_string(),
            J::Arr(fs.iter().map(|f| f.to_j()).collect()),
        ));
    }
    J::Obj(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nospace_minus_korean_rates_and_inline_eref() {
        assert!(is_arith("산출세액-기납부세액"));
        assert!(is_arith("100만원-50만원"));
        assert!(!is_arith("2025-01-01"));
        assert!(!is_arith("별표 1-1"));

        let (e, why) = parse_expr("산출세액-기납부세액", &[], false);
        assert_eq!(why, None);
        assert_eq!(
            e,
            Some(E::Bin(
                "sub",
                Box::new(E::Var("산출세액".into())),
                Box::new(E::Var("기납부세액".into()))
            ))
        );

        assert_eq!(
            number("백분의 20"),
            Some(E::Num(BigInt::from(1), BigInt::from(5), "rate"))
        );
        assert_eq!(
            number("천분의 5"),
            Some(E::Num(BigInt::from(1), BigInt::from(200), "rate"))
        );

        let inner = parse_expr("총수입금액-필요경비", &[], false);
        let ps = phrases("금액⟦E0⟧의 백분의 20", &[inner.clone()]);
        assert_eq!(ps.len(), 1);
        assert_eq!(
            ps[0].expr,
            E::Bin(
                "mul",
                Box::new(inner.0.unwrap()),
                Box::new(E::Num(BigInt::from(1), BigInt::from(5), "rate")),
            )
        );
    }
}
