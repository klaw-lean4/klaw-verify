//! 조약 원문 대조층 (`ksem/ktrty.py` Rust 포팅, #188/#190).
//!
//! `klaw-tables trty --trty DIR1,DIR2 --laws LAWS.jsonl --refs REFS.jsonl --out OUT`
//! - `TrtyService` XML 에서 조약 메타(`id`, `name`, `no`, `eff`, `ratified`: `<국회비준동의여부>`)와 `[본문]` 조 구조를 추출한다.
//! - 코퍼스 밖 조약 인용(`dst == null`)을 조약 원문에 대조해 `OUT/treaty_cites.jsonl` 을 쓰고,
//!   표준 출력에 `{"faults": [...], "logs": [...], "treaties": {...}}` JSON 한 줄을 낸다.

use crate::json::J;
use crate::xmltext::{self, TextRun};
use quick_xml::events::Event;
use quick_xml::Reader;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn rx_dot() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"[\sㆍ·・‧]").unwrap())
}

fn rx_body() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?s)\[본문\](.*?)(?:\[/본문\]|$)").unwrap())
}

fn rx_strip_gong() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?s)\[공고문\].*?\[/공고문\]").unwrap())
}

fn rx_strip_no() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?s)\[조약번호\].*?\[/조약번호\]").unwrap())
}

fn rx_head() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?m)^[ \t]*제\s*(\d+)\s*조(?:\s*의\s*(\d+))?([^\n]*)$").unwrap())
}

fn rx_head_bad_follow() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"^\s*(?:내지|및|또는|부터|까지|[,ㆍ·~∼-]|제\s*\d|(?:규정|조항|내용|본문|단서)(?:은|는|이|가|을|를|에|의))")
            .unwrap()
    })
}

fn rx_annex_marker() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)(?:부속서|의정서|부록|별표|부칙|부속협정|\bANNEX\b|\bPROTOCOL\b|\bAPPENDIX\b)",
        )
        .unwrap()
    })
}

fn is_sentence_like(rest: &str) -> bool {
    let t = rest.trim();
    t.ends_with("다.") || t.ends_with("다")
}

fn rx_treaty() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?:협약|협정|조약|의정서|규약|헌장|약정|합의서|교환각서)(?:$|[^가-힣])")
            .unwrap()
    })
}

fn rx_deleted_art() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"^\s*(?:\([^)]*\)\s*)?삭제(?:\s*(?:<[^>]*>|〈[^〉]*〉|\[[^\]]*\]))*\s*\.?\s*$")
            .unwrap()
    })
}

fn is_hangul_start(s: &str) -> bool {
    s.chars()
        .next()
        .is_some_and(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c))
}

fn is_head(rest: &str) -> bool {
    if is_hangul_start(rest) {
        return false;
    }
    !rx_head_bad_follow().is_match(rest)
}

pub fn tkey(name: &str) -> String {
    rx_dot().replace_all(name, "").into_owned()
}

fn artnum(main: &str, sub: &str) -> i64 {
    let m: i64 = main.parse().unwrap_or(0);
    let s: i64 = if sub.is_empty() {
        0
    } else {
        sub.parse().unwrap_or(0)
    };
    m * 1000 + s
}

fn artlabel(code: i64) -> String {
    if code <= 0 {
        return String::new();
    }
    let (m, s) = (code / 1000, code % 1000);
    if s > 0 {
        format!("제{m}조의{s}")
    } else {
        format!("제{m}조")
    }
}

fn ymd(s: &str) -> String {
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 8 {
        format!("{}-{}-{}", &digits[0..4], &digits[4..6], &digits[6..8])
    } else {
        s.trim().to_string()
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct Treaty {
    pub id: String,
    pub name: String,
    pub no: String,
    pub eff: String,
    pub ratified: String, // "Y" | "N" | ""
    pub arts: BTreeMap<i64, String>,
    pub deleted_arts: BTreeSet<i64>,
    pub contiguous: bool,
    pub n: usize,
}

fn extract_xml_tags(bytes: &[u8]) -> Result<(String, HashMap<String, String>), String> {
    let mut reader = Reader::from_reader(bytes);
    {
        let cfg = reader.config_mut();
        cfg.trim_text(false);
        // 0.42 는 기본으로 고립된 `&`(UnclosedReference)에서 읽기를 멈춘다. 0.37 은
        // 텍스트로 넘겨 unescape() 에서 판정했으므로 같은 경로를 타게 둔다.
        cfg.allow_dangling_amp = true;
    }
    let mut buf = Vec::new();
    let mut root_tag = String::new();
    let mut stack: Vec<String> = Vec::new();
    let mut texts: HashMap<String, String> = HashMap::new();
    let mut text_run = TextRun::new();
    let wanted = [
        "조약내용",
        "조약일련번호",
        "조약명_한글",
        "조약번호",
        "발효일자",
        "국회비준동의여부",
    ];
    let active_wanted = |stack: &[String]| -> Option<String> {
        stack
            .iter()
            .rev()
            .find(|tag| wanted.contains(&tag.as_str()))
            .cloned()
    };

    loop {
        let ev = match reader.read_event_into(&mut buf) {
            Ok(ev) => ev,
            Err(e) => return Err(xmltext::error_chain(&e)),
        };
        if text_run.push_event(&ev) {
            buf.clear();
            continue;
        }
        // 마크업 경계: 직전 텍스트 덩어리(Text + GeneralRef)를 0.37 의 Event::Text 한 건처럼 처리한다.
        // `<조약내용>` 내부에 `<p>`/`<span>` 등 중첩 태그가 있어도 가장 가까운 대상 태그에 누적한다 (#562).
        if let Some(raw) = text_run.take() {
            if let Some(cur) = active_wanted(&stack) {
                let t = xmltext::unescape(&raw)?;
                if !t.trim().is_empty() {
                    texts.entry(cur).or_default().push_str(&t);
                }
            }
        }
        match ev {
            Event::Start(e) => {
                let name = e.local_name().into_inner().to_string();
                if root_tag.is_empty() {
                    root_tag = name.clone();
                }
                if matches!(
                    name.as_str(),
                    "p" | "P" | "br" | "BR" | "div" | "DIV" | "li" | "LI"
                ) {
                    if let Some(cur) = active_wanted(&stack) {
                        let entry = texts.entry(cur).or_default();
                        if !entry.is_empty() && !entry.ends_with('\n') {
                            entry.push('\n');
                        }
                    }
                }
                stack.push(name);
            }
            Event::Empty(e) => {
                let name = e.local_name().into_inner().to_string();
                if root_tag.is_empty() {
                    root_tag = name.clone();
                }
                if matches!(name.as_str(), "br" | "BR" | "p" | "P" | "div" | "DIV") {
                    if let Some(cur) = active_wanted(&stack) {
                        let entry = texts.entry(cur).or_default();
                        if !entry.is_empty() && !entry.ends_with('\n') {
                            entry.push('\n');
                        }
                    }
                }
            }
            Event::End(_) => {
                stack.pop();
            }
            Event::CData(e) => {
                if let Some(cur) = active_wanted(&stack) {
                    let t: &str = e.as_ref();
                    if !t.trim().is_empty() {
                        texts.entry(cur).or_default().push_str(t);
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok((root_tag, texts))
}

pub fn parse_treaty_bytes(bytes: &[u8]) -> Result<Option<Treaty>, String> {
    let (root_tag, texts) = extract_xml_tags(bytes)?;
    if !root_tag.ends_with("TrtyService") {
        return Ok(None);
    }
    let get = |k: &str| texts.get(k).map(|s| s.as_str()).unwrap_or("");
    let body = get("조약내용")
        .replace("&nbsp;", " ")
        .replace("&middot;", "·");
    let text = if let Some(cap) = rx_body().captures(&body) {
        cap.get(1)
            .map(|m| m.as_str().to_string())
            .unwrap_or_default()
    } else {
        let s1 = rx_strip_gong().replace_all(&body, "");
        rx_strip_no().replace_all(&s1, "").into_owned()
    };

    let mut arts = BTreeMap::new();
    let mut deleted_arts = BTreeSet::new();
    let mut order = Vec::new();
    if !text.trim().is_empty() {
        let mut heads: Vec<(usize, usize, i64, String)> = Vec::new();
        let mut stop = text.len();
        for cap in rx_head().captures_iter(&text) {
            let rest = cap.get(3).map(|m| m.as_str()).unwrap_or("");
            if !is_head(rest) {
                continue;
            }
            let main_s = cap.get(1).map(|m| m.as_str()).unwrap_or("");
            let sub_s = cap.get(2).map(|m| m.as_str()).unwrap_or("");
            let code = artnum(main_s, sub_s);
            let full = cap.get(0).unwrap();
            if !heads.is_empty() && code == 1000 {
                // 본문 서술 문장(`제1조 ...한다.`)을 부속서 시작 경계로 오인하지 않는다 (#562).
                let prev_en = heads.last().unwrap().1;
                let has_annex = rx_annex_marker().is_match(&text[prev_en..full.start()]);
                if has_annex || !is_sentence_like(rest) {
                    stop = full.start();
                    break;
                }
                continue;
            }
            if let Some(&(_, _, prev_code, _)) = heads.last() {
                if code <= prev_code {
                    continue;
                }
            }
            heads.push((full.start(), full.end(), code, rest.to_string()));
        }
        for i in 0..heads.len() {
            let (_st, en, code, ref rest) = heads[i];
            let end = if i + 1 < heads.len() {
                heads[i + 1].0
            } else {
                stop
            };
            let body_seg = text[en..end].trim().to_string();
            let is_del = (rx_deleted_art().is_match(rest) && body_seg.is_empty())
                || (rest.trim().is_empty() && rx_deleted_art().is_match(&body_seg));
            if is_del {
                deleted_arts.insert(code);
            } else {
                arts.insert(code, body_seg);
            }
            order.push(code);
        }
    }

    let mains: Vec<i64> = order
        .iter()
        .copied()
        .filter(|c| c % 1000 == 0)
        .map(|c| c / 1000)
        .collect();
    let contiguous = !mains.is_empty()
        && mains.len() >= 3
        && mains.iter().enumerate().all(|(i, &m)| m == (i as i64) + 1);
    let rat_raw = get("국회비준동의여부").trim().to_ascii_uppercase();
    let ratified = if rat_raw == "Y" || rat_raw == "N" {
        rat_raw
    } else {
        String::new()
    };

    Ok(Some(Treaty {
        id: get("조약일련번호").trim().to_string(),
        name: get("조약명_한글").trim().to_string(),
        no: get("조약번호").trim().to_string(),
        eff: ymd(get("발효일자")),
        ratified,
        arts,
        deleted_arts,
        contiguous,
        n: mains.len(),
    }))
}

fn is_xml_candidate_path(p: &Path) -> bool {
    p.extension().and_then(|x| x.to_str()) == Some("xml")
}

fn collect_xml_files_checked_inner(
    dir: &Path,
    ancestors: &mut HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) -> Result<(), String> {
    if !dir.exists() {
        return Err(format!("조약 디렉터리가 존재하지 않음: {}", dir.display()));
    }
    let canon = fs::canonicalize(dir)
        .map_err(|e| format!("조약 디렉터리 정규화 실패 ({}): {e}", dir.display()))?;
    if !ancestors.insert(canon.clone()) {
        return Err(format!(
            "조약 디렉터리 심볼릭 링크 순환 감지: {}",
            dir.display()
        ));
    }
    let res = (|| -> Result<(), String> {
        let rd = fs::read_dir(dir)
            .map_err(|e| format!("조약 디렉터리 읽기 실패 ({}): {e}", dir.display()))?;
        for entry in rd {
            let entry = entry
                .map_err(|e| format!("조약 디렉터리 항목 읽기 실패 ({}): {e}", dir.display()))?;
            let p = entry.path();
            let sym_md = fs::symlink_metadata(&p).map_err(|e| {
                format!("조약 항목 링크 메타데이터 확인 실패 ({}): {e}", p.display())
            })?;
            let is_xml = is_xml_candidate_path(&p);
            if sym_md.file_type().is_symlink() {
                match fs::metadata(&p) {
                    Ok(md) if md.is_dir() => {
                        collect_xml_files_checked_inner(&p, ancestors, out)?;
                    }
                    Ok(md) if is_xml => {
                        if md.is_file() {
                            out.push(p);
                        } else {
                            return Err(format!(
                                "조약 XML 심볼릭 링크 대상이 일반 파일이 아님: {}",
                                p.display()
                            ));
                        }
                    }
                    Ok(_) => {}
                    Err(e) if is_xml => {
                        return Err(format!("깨진 조약 XML 심볼릭 링크 ({}): {e}", p.display()));
                    }
                    Err(_) => {
                        // 비-XML 깨진 심볼릭 링크는 무시해 기존 조약 로드를 깨뜨리지 않는다 (INV-05).
                    }
                }
            } else if sym_md.is_dir() {
                collect_xml_files_checked_inner(&p, ancestors, out)?;
            } else if is_xml {
                if sym_md.is_file() {
                    out.push(p);
                } else {
                    return Err(format!("조약 XML 항목이 일반 파일이 아님: {}", p.display()));
                }
            }
        }
        Ok(())
    })();
    ancestors.remove(&canon);
    res
}

fn collect_xml_files_checked(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let mut ancestors = HashSet::new();
    collect_xml_files_checked_inner(dir, &mut ancestors, out)
}

pub fn load_treaties_checked(dirs: &[String]) -> Result<Vec<Treaty>, String> {
    let mut out: Vec<Treaty> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    for d in dirs {
        let mut files = Vec::new();
        collect_xml_files_checked(Path::new(d), &mut files)?;
        files.sort();
        for f in files {
            let bytes =
                fs::read(&f).map_err(|e| format!("조약 XML 읽기 실패 ({}): {e}", f.display()))?;
            let Some(t) = parse_treaty_bytes(&bytes)
                .map_err(|e| format!("조약 XML 파싱 실패 ({}): {e}", f.display()))?
            else {
                continue;
            };
            if t.name.is_empty() {
                continue;
            }
            if !t.id.is_empty() {
                if !seen_ids.insert(t.id.clone()) {
                    continue;
                }
            } else if out.iter().any(|prev| {
                tkey(&prev.name) == tkey(&t.name)
                    && prev.no == t.no
                    && prev.arts == t.arts
                    && prev.deleted_arts == t.deleted_arts
            }) {
                continue;
            }
            out.push(t);
        }
    }
    Ok(out)
}

#[allow(dead_code)]
pub fn load_treaties(dirs: &[String]) -> Vec<Treaty> {
    load_treaties_checked(dirs).unwrap_or_default()
}

fn j_val(v: Option<&Value>) -> J {
    match v {
        None | Some(Value::Null) => J::Null,
        Some(Value::Bool(b)) => J::Bool(*b),
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                J::I(i)
            } else {
                J::Str(n.to_string())
            }
        }
        Some(Value::String(s)) => J::Str(s.clone()),
        Some(other) => J::Str(other.to_string()),
    }
}

fn val_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn run_trty(dirs: &[String], laws_p: &str, refs_p: &str, out_dir: &Path) -> Result<J, String> {
    if dirs.is_empty() {
        return Err("--trty 디렉터리가 지정되지 않음".into());
    }
    if laws_p.is_empty() {
        return Err("--laws 경로가 지정되지 않음".into());
    }
    if refs_p.is_empty() {
        return Err("--refs 경로가 지정되지 않음".into());
    }
    let treaties = load_treaties_checked(dirs)?;

    let mut lawname: HashMap<String, String> = HashMap::new();
    let f_laws = File::open(laws_p).map_err(|e| format!("laws 파일 열기 실패 ({laws_p}): {e}"))?;
    for (lineno, line_res) in BufReader::new(f_laws).lines().enumerate() {
        let ln =
            line_res.map_err(|e| format!("laws 파일 읽기 실패 ({laws_p}:{}): {e}", lineno + 1))?;
        if ln.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(&ln)
            .map_err(|e| format!("laws JSON 파싱 실패 ({laws_p}:{}): {e}", lineno + 1))?;
        let id = val_str(v.get("id"));
        let name = val_str(v.get("name"));
        if !id.is_empty() {
            lawname.insert(id, name);
        }
    }

    let mut byname: HashMap<String, usize> = HashMap::new();
    let mut dup: HashSet<String> = HashSet::new();
    for (idx, t) in treaties.iter().enumerate() {
        let k = tkey(&t.name);
        if byname.contains_key(&k) {
            dup.insert(k.clone());
        }
        byname.insert(k, idx);
    }

    let mut st: BTreeMap<String, i64> = BTreeMap::new();
    st.insert("treaties".into(), treaties.len() as i64);
    st.insert(
        "treaties_with_articles".into(),
        treaties
            .iter()
            .filter(|t| !t.arts.is_empty() || !t.deleted_arts.is_empty())
            .count() as i64,
    );
    st.insert(
        "treaties_contiguous".into(),
        treaties.iter().filter(|t| t.contiguous).count() as i64,
    );

    let mut rows: Vec<J> = Vec::new();
    let mut faults: Vec<J> = Vec::new();

    let f_refs = File::open(refs_p).map_err(|e| format!("refs 파일 열기 실패 ({refs_p}): {e}"))?;
    for (lineno, line_res) in BufReader::new(f_refs).lines().enumerate() {
        let ln =
            line_res.map_err(|e| format!("refs 파일 읽기 실패 ({refs_p}:{}): {e}", lineno + 1))?;
        if ln.trim().is_empty() {
            continue;
        }
        let r: Value = serde_json::from_str(&ln)
            .map_err(|e| format!("refs JSON 파싱 실패 ({refs_p}:{}): {e}", lineno + 1))?;
        if r.get("dst").is_some_and(|d| !d.is_null()) {
            continue;
        }
        let nm = r.get("dst_name").and_then(|x| x.as_str()).unwrap_or("");
        if nm.is_empty() || !rx_treaty().is_match(nm) {
            continue;
        }
        *st.entry("cites".into()).or_insert(0) += 1;
        let src_val = r.get("src");
        let src_key = val_str(src_val);
        let src_name = r
            .get("src_name")
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| lawname.get(&src_key).cloned())
            .unwrap_or_default();
        let src_art = r.get("src_art");
        let src_art_i = src_art.and_then(|x| x.as_i64()).unwrap_or(0);
        let dst_art = r.get("dst_art").and_then(|x| x.as_i64()).unwrap_or(0);
        let quote = r.get("quote").and_then(|x| x.as_str()).unwrap_or("");

        let k = tkey(nm);
        let t_opt = if dup.contains(&k) {
            None
        } else {
            byname.get(&k).map(|&idx| &treaties[idx])
        };

        let mut fields: Vec<(&'static str, J)> = vec![
            ("src", j_val(src_val)),
            ("src_name", J::Str(src_name.clone())),
            ("src_art", j_val(src_art)),
            ("treaty_name", J::s(nm)),
            ("art", J::I(dst_art)),
            ("quote", J::s(quote)),
        ];

        let link: &'static str = match t_opt {
            None => {
                if dup.contains(&k) {
                    "ambiguous"
                } else {
                    "unlinked"
                }
            }
            Some(t) => {
                fields.push(("treaty", J::Str(t.id.clone())));
                fields.push(("treaty_no", J::Str(t.no.clone())));
                if dst_art == 0 {
                    "treaty"
                } else if t.deleted_arts.contains(&dst_art) {
                    let msg = format!(
                        "{src_name} {}가 인용한 「{}」 {}가 조약 원문(조약 {})에서 삭제됨",
                        artlabel(src_art_i),
                        t.name,
                        artlabel(dst_art),
                        t.no
                    );
                    faults.push(J::Obj(vec![
                        ("grade", J::s("M")),
                        ("kind", J::s("treatyCiteDeleted")),
                        ("law", j_val(src_val)),
                        ("law_name", J::Str(src_name.clone())),
                        ("art", j_val(src_art)),
                        ("treaty", J::Str(t.id.clone())),
                        ("treaty_name", J::Str(t.name.clone())),
                        ("treaty_no", J::Str(t.no.clone())),
                        ("treaty_art", J::I(dst_art)),
                        ("quote", J::s(quote)),
                        ("msg", J::Str(msg)),
                    ]));
                    "deleted"
                } else if t.arts.contains_key(&dst_art) {
                    "live"
                } else if !t.contiguous {
                    "unverifiable"
                } else {
                    let msg = format!(
                        "{src_name} {}가 인용한 「{}」 {}가 조약 원문(조약 {}) 본문에 없다 (본문의 조는 제1조~제{}조)",
                        artlabel(src_art_i),
                        t.name,
                        artlabel(dst_art),
                        t.no,
                        t.n
                    );
                    faults.push(J::Obj(vec![
                        ("grade", J::s("M")),
                        ("kind", J::s("treatyCiteMissing")),
                        ("law", j_val(src_val)),
                        ("law_name", J::Str(src_name.clone())),
                        ("art", j_val(src_art)),
                        ("treaty", J::Str(t.id.clone())),
                        ("treaty_name", J::Str(t.name.clone())),
                        ("treaty_no", J::Str(t.no.clone())),
                        ("treaty_art", J::I(dst_art)),
                        ("quote", J::s(quote)),
                        ("msg", J::Str(msg)),
                    ]));
                    "absent"
                }
            }
        };
        fields.push(("link", J::s(link)));
        *st.entry(link.into()).or_insert(0) += 1;
        rows.push(J::Obj(fields));
    }

    fs::create_dir_all(out_dir)
        .map_err(|e| format!("출력 디렉터리 생성 실패 ({}): {e}", out_dir.display()))?;
    let out_file = out_dir.join("treaty_cites.jsonl");
    let mut fo = BufWriter::new(
        File::create(&out_file)
            .map_err(|e| format!("출력 파일 생성 실패 ({}): {e}", out_file.display()))?,
    );
    for row in &rows {
        fo.write_all(row.dumps().as_bytes())
            .map_err(|e| format!("출력 쓰기 실패: {e}"))?;
        fo.write_all(b"\n")
            .map_err(|e| format!("출력 쓰기 실패: {e}"))?;
    }
    fo.flush().map_err(|e| format!("출력 flush 실패: {e}"))?;

    let log_line = format!(
        "[3e trty] 조약 {}건(조 구조 {}), 조약 인용 {}, 조까지 이음 {}, 신호 {}",
        st.get("treaties").copied().unwrap_or(0),
        st.get("treaties_with_articles").copied().unwrap_or(0),
        st.get("cites").copied().unwrap_or(0),
        st.get("live").copied().unwrap_or(0),
        faults.len()
    );
    let st_obj = J::Obj(
        st.iter()
            .map(|(k, &v)| {
                (
                    Box::leak(k.clone().into_boxed_str()) as &'static str,
                    J::I(v),
                )
            })
            .collect(),
    );
    Ok(J::Obj(vec![
        ("faults", J::Arr(faults)),
        ("logs", J::Arr(vec![J::Str(log_line)])),
        ("treaties", st_obj),
    ]))
}

fn walk_trty_dir_following_symlinks(
    root: &Path,
    cur: &Path,
    ancestors: &mut HashSet<PathBuf>,
    entries: &mut Vec<(String, PathBuf)>,
) -> Option<()> {
    let canon = fs::canonicalize(cur).ok()?;
    if !ancestors.insert(canon.clone()) {
        // 심볼릭 링크 디렉터리 순환 감지 시 캐시를 비활성화한다 (#51 B2).
        return None;
    }
    let res = (|| -> Option<()> {
        let rd = fs::read_dir(cur).ok()?;
        for ent in rd {
            let ent = ent.ok()?;
            let p = ent.path();
            // collect_xml_files_checked 와 대칭으로 symlink_metadata 로 먼저 분류한다 (#51 N1):
            // 깨진/비정규 비-XML 항목은 수집 경로와 동일하게 무시해 캐시 영구 비활성화를 막고,
            // 깨진/비정규 .xml 항목은 None 을 반환해 캐시를 끈다 (과소 무효화 금지).
            let sym_md = fs::symlink_metadata(&p).ok()?;
            let is_xml = is_xml_candidate_path(&p);
            if sym_md.file_type().is_symlink() {
                match fs::metadata(&p) {
                    Ok(md) if md.is_dir() => {
                        walk_trty_dir_following_symlinks(root, &p, ancestors, entries)?;
                    }
                    Ok(md) if is_xml => {
                        if md.is_file() {
                            let rel = p
                                .strip_prefix(root)
                                .ok()?
                                .to_string_lossy()
                                .replace('\\', "/");
                            entries.push((rel, p));
                        } else {
                            return None;
                        }
                    }
                    Ok(_) => {}
                    Err(_) if is_xml => return None,
                    Err(_) => {}
                }
            } else if sym_md.is_dir() {
                walk_trty_dir_following_symlinks(root, &p, ancestors, entries)?;
            } else if is_xml {
                if sym_md.is_file() {
                    let rel = p
                        .strip_prefix(root)
                        .ok()?
                        .to_string_lossy()
                        .replace('\\', "/");
                    entries.push((rel, p));
                } else {
                    return None;
                }
            }
        }
        Some(())
    })();
    ancestors.remove(&canon);
    res
}

/// `sha2` 0.11 에서 `Sha256: io::Write` 가 사라졌으므로 파일 전체를 `Digest::update` 루프로 해시한다(0.10 `io::copy` 와 동일 바이트).
fn update_sha256_file(h: &mut sha2::Sha256, f: &mut File) -> std::io::Result<()> {
    use sha2::Digest;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(())
}

fn trty_input_sha(dirs: &[String], laws_p: &str, refs_p: &str) -> Option<String> {
    use sha2::{Digest, Sha256};
    if laws_p == "-" || refs_p == "-" {
        return None;
    }
    let mut h = Sha256::new();
    h.update(b"klaw-tables-ktrty-input-v2\0");
    for fp in [laws_p, refs_p] {
        let mut f = File::open(fp).ok()?;
        let mut sub = Sha256::new();
        update_sha256_file(&mut sub, &mut f).ok()?;
        h.update((fp.len() as u64).to_le_bytes());
        h.update(fp.as_bytes());
        h.update(sub.finalize());
    }
    h.update((dirs.len() as u64).to_le_bytes());
    for d in dirs {
        h.update((d.len() as u64).to_le_bytes());
        h.update(d.as_bytes());
        let dp = Path::new(d);
        let md = fs::metadata(dp).ok()?;
        if !md.is_dir() {
            return None;
        }
        let mut entries: Vec<(String, PathBuf)> = Vec::new();
        let mut ancestors: HashSet<PathBuf> = HashSet::new();
        walk_trty_dir_following_symlinks(dp, dp, &mut ancestors, &mut entries)?;
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        h.update((entries.len() as u64).to_le_bytes());
        for (rel, ep) in entries {
            h.update((rel.len() as u64).to_le_bytes());
            h.update(rel.as_bytes());
            let mut f = File::open(&ep).ok()?;
            let mut sub = Sha256::new();
            update_sha256_file(&mut sub, &mut f).ok()?;
            h.update(sub.finalize());
        }
    }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

const STALE_STAGE_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(600);

/// 스테이지 디렉터리 소유 프로세스의 종료 여부를 보수적으로 판정한다 (`INV-07`, `#51` N2).
///
/// - `pid == 현재 프로세스`: 살아 있으므로 `false`.
/// - `pid == 0`: 센티넬 죽은 스테이지이므로 즉시 `true`.
/// - Linux `/proc/<pid>` 가 보이면 동일 PID 네임스페이스 내 생존이 확정되므로 경과 시간과 무관하게 `false` (장시간 실행 보호).
/// - `/proc/<pid>` 가 보이지 않더라도 `hidepid` 마운트 또는 컨테이너 간 공유 볼륨(타 PID 네임스페이스)에서는
///   살아 있는 프로세스의 `/proc/<pid>` 가 은닉될 수 있으므로, 최소 경과 시간(`STALE_STAGE_MAX_AGE`)을 함께 요구한다.
fn is_dead_stage_owner_with_age(pid: u32, age: Option<std::time::Duration>) -> bool {
    if pid == std::process::id() {
        return false;
    }
    if pid == 0 {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        if Path::new(&format!("/proc/{pid}")).exists() {
            return false;
        }
    }
    age.is_some_and(|a| a >= STALE_STAGE_MAX_AGE)
}

fn is_dead_stage_owner(pid: u32, stage_path: &Path) -> bool {
    let age = fs::metadata(stage_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|mt| mt.elapsed().ok());
    is_dead_stage_owner_with_age(pid, age)
}

fn parse_ktrty_stage_pid(name: &str) -> Option<u32> {
    let inner = name.strip_prefix("._ktrty_stage.")?.strip_suffix(".tmp")?;
    let (pid_str, _seq_str) = inner.split_once('.')?;
    pid_str.parse::<u32>().ok()
}

fn cleanup_dead_ktrty_stages(out_dir: &Path) {
    let Ok(rd) = fs::read_dir(out_dir) else {
        return;
    };
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if let Some(pid) = parse_ktrty_stage_pid(&name) {
            let p = ent.path();
            if is_dead_stage_owner(pid, &p) {
                let _ = fs::remove_dir_all(&p);
            }
        }
    }
}

fn restore_ktrty_pack_staged(out_dir: &Path, files: &[(String, Vec<u8>)]) -> Result<(), String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static STAGE_SEQ: AtomicU64 = AtomicU64::new(0);
    if !files.iter().any(|(r, _)| r == "treaty_cites.jsonl") {
        return Err("ktrty pack missing required treaty_cites.jsonl".into());
    }
    fs::create_dir_all(out_dir).map_err(|e| format!("mkdir {}: {e}", out_dir.display()))?;
    cleanup_dead_ktrty_stages(out_dir);
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage_dir = out_dir.join(format!("._ktrty_stage.{}.{seq}.tmp", std::process::id()));
    let _ = fs::remove_dir_all(&stage_dir);
    fs::create_dir_all(&stage_dir).map_err(|e| format!("mkdir {}: {e}", stage_dir.display()))?;

    let mut swapped: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::with_capacity(files.len());
    let res = (|| -> Result<(), String> {
        crate::subpass_cache::materialize_stage_files(&stage_dir, files)?;
        // 교체 시작 전에 모든 기존 대상의 상태(부재 vs 일반 파일 바이트)를 확정한다.
        // 읽기 실패나 심볼릭 링크·디렉터리 충돌이 있으면 단 하나의 파일도 교체하기 전에 중단한다 (INV-07).
        let mut pre_targets: Vec<(PathBuf, PathBuf, Option<Vec<u8>>)> =
            Vec::with_capacity(files.len());
        for (rel, _) in files {
            let staged_file = stage_dir.join(rel);
            let target = out_dir.join(rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
            }
            let prev = match fs::symlink_metadata(&target) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => {
                    return Err(format!(
                        "기존 출력 메타데이터 확인 실패 ({}): {e}",
                        target.display()
                    ));
                }
                Ok(sm) if sm.file_type().is_file() => {
                    let b = fs::read(&target).map_err(|e| {
                        format!("기존 출력 백업 읽기 실패 ({}): {e}", target.display())
                    })?;
                    Some(b)
                }
                Ok(_) => {
                    return Err(format!(
                        "출력 대상 경로가 일반 파일이 아님 ({})",
                        target.display()
                    ));
                }
            };
            pre_targets.push((staged_file, target, prev));
        }
        for (staged_file, target, prev) in pre_targets {
            fs::rename(&staged_file, &target)
                .map_err(|e| format!("rename {}: {e}", target.display()))?;
            swapped.push((target, prev));
        }
        Ok(())
    })();

    let final_res = match res {
        Ok(()) => Ok(()),
        Err(mut err_msg) => {
            let mut rb_errs: Vec<String> = Vec::new();
            for (target, prev) in swapped.into_iter().rev() {
                match prev {
                    Some(bytes) => {
                        if let Err(e) = fs::write(&target, bytes) {
                            rb_errs.push(format!("복원 실패 ({}): {e}", target.display()));
                        }
                    }
                    None => match fs::remove_file(&target) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => {
                            rb_errs
                                .push(format!("신규 파일 제거 실패 ({}): {e}", target.display()));
                        }
                    },
                }
            }
            if !rb_errs.is_empty() {
                err_msg.push_str(&format!(" (롤백 오류: {})", rb_errs.join("; ")));
            }
            Err(err_msg)
        }
    };
    let _ = fs::remove_dir_all(&stage_dir);
    final_res
}

pub(crate) fn run_trty_cached(
    dirs: &[String],
    laws_p: &str,
    refs_p: &str,
    out_dir: &Path,
    cache_dir: Option<&Path>,
) -> Result<(J, bool), String> {
    use crate::subpass_cache::{
        evict_corrupt_if_same_file, load_subpass_with_meta, store_subpass, subpass_key,
        subpass_path, SubpassPack,
    };
    if let Some(croot) = cache_dir {
        if let Some(in_sha) = trty_input_sha(dirs, laws_p, refs_p) {
            let cdir = croot.join("tables_v1");
            let sig = subpass_key("ktrty", env!("KLAW_TABLES_SUB_KTRTY_HASH"), &in_sha);
            if let Some((raw_pack, opened_md)) = load_subpass_with_meta(&cdir, "ktrty", &sig) {
                match SubpassPack::decode(&raw_pack)
                    .and_then(|pack| restore_ktrty_pack_staged(out_dir, &pack.files).map(|()| pack))
                {
                    Ok(pack) => return Ok((J::Raw(pack.summary_json), true)),
                    Err(e) => {
                        eprintln!(
                            "[주의] klaw-tables: ktrty 캐시 복원 거부({}) — 폐기 후 재계산합니다: {e}",
                            cdir.display()
                        );
                        evict_corrupt_if_same_file(
                            &cdir,
                            &subpass_path(&cdir, "ktrty", &sig),
                            &opened_md,
                        );
                    }
                }
            }
            let out = run_trty(dirs, laws_p, refs_p, out_dir)?;
            let tc_path = out_dir.join("treaty_cites.jsonl");
            if let Ok(tc_bytes) = fs::read(&tc_path) {
                let pack = SubpassPack {
                    summary_json: out.dumps(),
                    extra_jsons: Vec::new(),
                    mods: Vec::new(),
                    warnings: Vec::new(),
                    files: vec![("treaty_cites.jsonl".to_string(), tc_bytes)],
                };
                if let Ok(enc) = pack.encode() {
                    if let Err(e) = store_subpass(&cdir, "ktrty", &sig, &enc) {
                        eprintln!(
                            "[주의] klaw-tables: ktrty 캐시 저장 실패({}): {e}",
                            cdir.display()
                        );
                    }
                }
            }
            return Ok((out, false));
        }
    }
    let out = run_trty(dirs, laws_p, refs_p, out_dir)?;
    Ok((out, false))
}

pub fn main(args: &[String]) {
    use crate::cli;
    let (mut trty_arg, mut laws_p, mut refs_p, mut out_dir, mut cache_dir_opt) = (
        None::<String>,
        None::<String>,
        None::<String>,
        None::<PathBuf>,
        None::<String>,
    );
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--trty" => {
                let v = cli::value(args, &mut i, "--trty");
                cli::set_once(&mut trty_arg, "--trty", v);
            }
            "--laws" => {
                let v = cli::value(args, &mut i, "--laws");
                cli::set_once(&mut laws_p, "--laws", v);
            }
            "--refs" => {
                let v = cli::value(args, &mut i, "--refs");
                cli::set_once(&mut refs_p, "--refs", v);
            }
            "--out" => {
                let v = cli::value(args, &mut i, "--out");
                cli::set_once(&mut out_dir, "--out", PathBuf::from(v));
            }
            "--cache-dir" => {
                let v = cli::value(args, &mut i, "--cache-dir");
                cli::set_once(&mut cache_dir_opt, "--cache-dir", v);
            }
            a => cli::usage(&format!("모르는 인자 {a}")),
        }
        i += 1;
    }
    let trty_arg = trty_arg.unwrap_or_default();
    let laws_p = laws_p.unwrap_or_else(|| cli::usage("--laws 가 없습니다"));
    let refs_p = refs_p.unwrap_or_else(|| cli::usage("--refs 가 없습니다"));
    let out_dir = out_dir.unwrap_or_else(|| cli::usage("--out 이 없습니다"));
    let cache_dir = cache_dir_opt
        .or_else(|| std::env::var("KLAW_TABLES_CACHE_DIR").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    let dirs: Vec<String> = trty_arg
        .split(',')
        .filter(|x| !x.is_empty())
        .map(String::from)
        .collect();
    match run_trty_cached(&dirs, &laws_p, &refs_p, &out_dir, cache_dir.as_deref()) {
        Ok((out, _hit)) => crate::print_summary(&out),
        Err(e) => {
            eprintln!("klaw-tables trty 오류: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_treaty_ratified_flag() {
        let xml_y = r#"<?xml version="1.0" encoding="UTF-8"?>
<TrtyService>
  <조약일련번호>101</조약일련번호>
  <조약명_한글>대한민국과 시험국 간의 조약</조약명_한글>
  <조약번호>2001</조약번호>
  <발효일자>20250101</발효일자>
  <국회비준동의여부>Y</국회비준동의여부>
  <조약내용>[본문]
제1조 목적
본문1
제2조 정의
본문2
제3조 효력
본문3
[/본문]</조약내용>
</TrtyService>"#;
        let t = parse_treaty_bytes(xml_y.as_bytes()).unwrap().unwrap();
        assert_eq!(t.id, "101");
        assert_eq!(t.ratified, "Y");
        assert!(t.contiguous);
        assert_eq!(t.n, 3);

        let xml_n = r#"<TrtyService><조약일련번호>102</조약일련번호><조약명_한글>행정협정</조약명_한글><국회비준동의여부>n</국회비준동의여부><조약내용></조약내용></TrtyService>"#;
        assert_eq!(
            parse_treaty_bytes(xml_n.as_bytes())
                .unwrap()
                .unwrap()
                .ratified,
            "N"
        );

        let xml_u = r#"<TrtyService><조약일련번호>103</조약일련번호><조약명_한글>미상협정</조약명_한글><조약내용></조약내용></TrtyService>"#;
        assert_eq!(
            parse_treaty_bytes(xml_u.as_bytes())
                .unwrap()
                .unwrap()
                .ratified,
            ""
        );
    }

    #[test]
    fn inv10_quick_xml_042_entity_unescape_matches_037_semantics() {
        // 양성 대조(quick-xml 0.42 이행): 0.37 `BytesText::unescape()` 와 같은 규칙으로
        // - 미리 정의된 엔티티(&lt; &gt; &amp; &quot; &apos;)와 10·16진수 문자 참조를 해석하고
        // - 0.42 가 Text/GeneralRef 로 쪼갠 덩어리를 이어 붙여 엔티티 주변 공백을 보존하며
        // - 겹쳐 쓴 &amp;lt; 는 한 번만 해석한다("&lt;", "<" 아님).
        let xml = r#"<TrtyService>
  <조약일련번호>501</조약일련번호>
  <조약명_한글>대한민국 &amp; 시험국 &#65;&#x42; &quot;협정&quot; &apos;1&apos;</조약명_한글>
  <조약번호>5101</조약번호>
  <발효일자>20250101</발효일자>
  <조약내용>[본문]
제1조 목적
본문 &lt;1&gt; &amp;lt; 유지 &lt; &gt; 공백보존
제2조 정의
본문2
[/본문]</조약내용>
</TrtyService>"#;
        let t = parse_treaty_bytes(xml.as_bytes()).unwrap().unwrap();
        assert_eq!(t.name, "대한민국 & 시험국 AB \"협정\" '1'");
        assert_eq!(t.id, "501");
        assert_eq!(t.n, 2, "조문 추출: {:?}", t.arts.keys().collect::<Vec<_>>());
        assert_eq!(
            t.arts.get(&1000).map(|s| s.as_str()),
            Some("본문 <1> &lt; 유지 < > 공백보존"),
            "엔티티 해석·단일 패스·공백 보존: {:?}",
            t.arts
        );
        // &amp;nbsp; → "&nbsp;" → 공백 치환(기존 후처리 유지)
        let xml_nbsp = r#"<TrtyService><조약일련번호>502</조약일련번호><조약내용>[본문]제1조 목적
A &amp;nbsp; B[/본문]</조약내용></TrtyService>"#;
        let t2 = parse_treaty_bytes(xml_nbsp.as_bytes()).unwrap().unwrap();
        assert_eq!(t2.arts.get(&1000).map(|s| s.as_str()), Some("A   B"));

        // 음성 대조: 0.37 처럼 미지 엔티티(&nbsp;)·미종결 & 는 대상 태그 안에서 오류다.
        let bad_entity = r#"<TrtyService><조약명_한글>A&nbsp;B</조약명_한글></TrtyService>"#;
        assert!(parse_treaty_bytes(bad_entity.as_bytes()).is_err());
        let dangling = r#"<TrtyService><조약명_한글>A & B</조약명_한글></TrtyService>"#;
        assert!(parse_treaty_bytes(dangling.as_bytes()).is_err());

        // 음성 대조: 대상 태그 밖의 같은 문자열은 0.37 처럼 해석하지 않고 건너뛴다.
        let outside =
            r#"<TrtyService><기타>A&nbsp;B &</기타><조약일련번호>7</조약일련번호></TrtyService>"#;
        let t3 = parse_treaty_bytes(outside.as_bytes()).unwrap().unwrap();
        assert_eq!(t3.id, "7");
    }

    #[test]
    fn inv10_issue257_quick_xml_error_cause_restored() {
        // 양성 대조: 정상 문자 참조·엔티티는 그대로 해석되고 Ok 로 남는다 (INV-10, #257).
        assert_eq!(crate::xmltext::unescape("A&#65;&amp;B").unwrap(), "AA&B");
        let ok = r#"<TrtyService><조약일련번호>601</조약일련번호><조약명_한글>A &amp; B</조약명_한글></TrtyService>"#;
        let t = parse_treaty_bytes(ok.as_bytes()).unwrap().unwrap();
        assert_eq!(t.id, "601");
        assert_eq!(t.name, "A & B");

        // 음성 대조 1: 잘못된 문자 참조 `&#0;` — 0.43 `EscapeError::Display` 의 총칭 문자열
        // (`invalid character reference`)만으로는 잃는 원인(`0x0 character is not permitted in XML`)이
        // `source()` 사슬에서 복원되어야 한다.
        let e = crate::xmltext::unescape("&#0;").unwrap_err();
        assert!(
            e.contains("invalid character reference")
                && e.contains("0x0 character is not permitted in XML"),
            "escape 원인 누락: {e:?}"
        );
        // 같은 입력이 `parse_treaty_bytes` 경유로도 Err 이고 원인을 보존한다 (Ok/Err 판정 불변).
        let bad_ref = r#"<TrtyService><조약일련번호>602</조약일련번호><조약명_한글>&#0;</조약명_한글></TrtyService>"#;
        let e = parse_treaty_bytes(bad_ref.as_bytes()).unwrap_err();
        assert!(
            e.contains("0x0 character is not permitted in XML"),
            "parse 경유 원인 누락: {e:?}"
        );

        // `quick_xml::Error` 와 `EscapeError` 양쪽의 `source()` 사슬을 끝까지 따라가되,
        // 범위가 있는 바깥 `Display` 문구는 유지한다.
        let esc = quick_xml::escape::EscapeError::InvalidCharRef(
            quick_xml::escape::ParseCharRefError::UnexpectedSign,
        );
        assert_eq!(
            crate::xmltext::error_chain(&esc),
            "invalid character reference: unexpected number sign"
        );
        let nested = quick_xml::Error::Escape(esc);
        let s = crate::xmltext::error_chain(&nested);
        assert!(
            s.starts_with("ill-formed XML: invalid character reference: "),
            "Error -> EscapeError -> ParseCharRefError 사슬 누락: {s:?}"
        );
        assert!(s.ends_with("unexpected number sign"), "원인 누락: {s:?}");

        // 음성 대조 2: 대상 태그 안의 미종결 `&`(`A & B`) — 바깥 `Display` 의 범위(`at 2..5:`)와
        // 원인(`entity or character reference not closed`)이 모두 남는다.
        let dangling = r#"<TrtyService><조약명_한글>A & B</조약명_한글></TrtyService>"#;
        let e = parse_treaty_bytes(dangling.as_bytes()).unwrap_err();
        assert!(e.contains("at 2..5:"), "미종결 & 범위 누락: {e:?}");
        assert!(
            e.contains("entity or character reference not closed"),
            "미종결 & 원인 누락: {e:?}"
        );

        // 음성 대조 3: reader 오류 arm(ktrty.rs:179) — `ill-formed XML` 총칭 표시 뒤에
        // 태그 불일치 원인이 붙는다.
        let bad_reader = r#"<TrtyService><조약명_한글>a</조약번호></TrtyService>"#;
        let e = parse_treaty_bytes(bad_reader.as_bytes()).unwrap_err();
        assert!(
            e.contains("ill-formed XML")
                && e.contains("expected `</조약명_한글>`")
                && e.contains("`</조약번호>` was found"),
            "reader 오류 원인 누락: {e:?}"
        );
    }

    #[test]
    fn parse_treaty_nested_tags_and_inline_article1_ref() {
        // #562: 중첩 태그(`<p>`) 보존 및 본문 내 `제1조 규정은 ...한다.` 오절단 방지
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<TrtyService>
  <조약일련번호>201</조약일련번호>
  <조약명_한글>항공협정</조약명_한글>
  <조약번호>2101</조약번호>
  <발효일자>20250101</발효일자>
  <조약내용><p>제1조 목적</p><p>목적 본문</p><p>제2조 적용범위</p><p>제1조 규정은 민간항공기에 적용한다.</p><p>제3조 효력</p><p>효력 본문</p></조약내용>
</TrtyService>"#;
        let t = parse_treaty_bytes(xml.as_bytes()).unwrap().unwrap();
        assert_eq!(
            t.n,
            3,
            "제1~3조 모두 추출되어야 함: {:?}",
            t.arts.keys().collect::<Vec<_>>()
        );
        assert!(t.contiguous);
        assert!(t.arts.contains_key(&3000));
    }

    #[test]
    fn trty_detects_deleted_article_exchange_note_dedup_and_io_errors() {
        let dir = std::env::temp_dir().join(format!("klaw_ktrty_610_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let d1 = dir.join("t1");
        let d2 = dir.join("t2");
        let out = dir.join("out");
        fs::create_dir_all(&d1).unwrap();
        fs::create_dir_all(&d2).unwrap();

        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<TrtyService>
  <조약일련번호>301</조약일련번호>
  <조약명_한글>대한민국과 갑국 간의 교환각서</조약명_한글>
  <조약번호>3101</조약번호>
  <발효일자>20250101</발효일자>
  <조약내용>[본문]
제1조 목적
본문1
제2조 삭제 &lt;2024.1.1.&gt;
제3조 효력
본문3
[/본문]</조약내용>
</TrtyService>"#;
        fs::write(d1.join("a.xml"), xml).unwrap();
        fs::write(d2.join("a_copy.xml"), xml).unwrap();

        let laws_p = dir.join("laws.jsonl");
        let refs_p = dir.join("refs.jsonl");
        fs::write(&laws_p, "{\"id\":\"L1\",\"name\":\"시험법\"}\n").unwrap();
        fs::write(
            &refs_p,
            "{\"src\":\"L1\",\"src_art\":5000,\"dst\":null,\"dst_name\":\"대한민국과 갑국 간의 교환각서\",\"dst_art\":2000,\"quote\":\"교환각서 제2조\"}\n",
        )
        .unwrap();

        let res = run_trty(
            &[
                d1.to_string_lossy().into_owned(),
                d2.to_string_lossy().into_owned(),
            ],
            laws_p.to_str().unwrap(),
            refs_p.to_str().unwrap(),
            &out,
        )
        .unwrap();
        let s = res.dumps();
        assert!(
            s.contains(r#""treaties": 1"#),
            "동일 조약 중복 제거 필요: {s}"
        );
        assert!(
            s.contains(r#""kind": "treatyCiteDeleted""#),
            "삭제 조문 신호 필요: {s}"
        );
        let cites = fs::read_to_string(out.join("treaty_cites.jsonl")).unwrap();
        assert!(cites.contains(r#""link": "deleted""#), "got: {cites}");

        // 없는 경로 / 손상된 refs JSONL 오류 반환
        let bad_dir = dir.join("no_such_dir");
        assert!(run_trty(
            &[bad_dir.to_string_lossy().into_owned()],
            laws_p.to_str().unwrap(),
            refs_p.to_str().unwrap(),
            &out,
        )
        .is_err());
        let bad_refs = dir.join("bad_refs.jsonl");
        fs::write(&bad_refs, "{not json\n").unwrap();
        assert!(run_trty(
            &[d1.to_string_lossy().into_owned()],
            laws_p.to_str().unwrap(),
            bad_refs.to_str().unwrap(),
            &out,
        )
        .is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_ktrty_cache_cold_warm_symlink_xml_invalidation_and_corrupt_fallback() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_ktrty_cache_51_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        let trty_dir = dir.join("trty");
        let ext_dir = dir.join("ext_xml");
        let cache_dir = dir.join("cache");
        let out_cold = dir.join("out_cold");
        let out_warm = dir.join("out_warm");
        fs::create_dir_all(&trty_dir).unwrap();
        fs::create_dir_all(&ext_dir).unwrap();

        let mk_xml = |art2_line: &str| -> String {
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<TrtyService>\n  <조약일련번호>701</조약일련번호>\n  <조약명_한글>대한민국과 을국 간의 협정</조약명_한글>\n  <조약번호>7101</조약번호>\n  <발효일자>20250101</발효일자>\n  <조약내용>[본문]\n제1조 목적\n본문1\n{art2_line}\n제3조 효력\n본문3\n[/본문]</조약내용>\n</TrtyService>"
            )
        };
        let target_xml = ext_dir.join("real_treaty.xml");
        fs::write(&target_xml, mk_xml("제2조 삭제 &lt;2024.1.1.&gt;")).unwrap();

        // Unix 에서는 심볼릭 링크 파일 + 심볼릭 링크 하위 디렉터리를 생성하고, 권한 제한 Windows 에서는 일반 파일로 검증
        let linked_in_trty = trty_dir.join("linked_treaty.xml");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target_xml, &linked_in_trty).unwrap();
            let sub_ext = dir.join("ext_subdir");
            fs::create_dir_all(&sub_ext).unwrap();
            fs::write(
                sub_ext.join("extra.xml"),
                "<TrtyService><조약일련번호>702</조약일련번호><조약명_한글>보조약정</조약명_한글><조약내용>제1조 정의\n본문</조약내용></TrtyService>",
            )
            .unwrap();
            std::os::unix::fs::symlink(&sub_ext, trty_dir.join("sub_link")).unwrap();
        }
        #[cfg(not(unix))]
        {
            fs::copy(&target_xml, &linked_in_trty).unwrap();
        }

        let laws_p = dir.join("laws.jsonl");
        let refs_p = dir.join("refs.jsonl");
        fs::write(&laws_p, "{\"id\":\"L1\",\"name\":\"시험법\"}\n").unwrap();
        fs::write(
            &refs_p,
            "{\"src\":\"L1\",\"src_art\":5000,\"dst\":null,\"dst_name\":\"대한민국과 을국 간의 협정\",\"dst_art\":2000,\"quote\":\"협정 제2조\"}\n",
        )
        .unwrap();
        let dirs = vec![trty_dir.to_string_lossy().into_owned()];
        let laws_s = laws_p.to_str().unwrap();
        let refs_s = refs_p.to_str().unwrap();

        // 1) 콜드 실행 -> 캐시 미스 및 저장
        let (sum_cold, hit0) =
            run_trty_cached(&dirs, laws_s, refs_s, &out_cold, Some(&cache_dir)).unwrap();
        assert!(!hit0);
        let cites_v1 = fs::read(out_cold.join("treaty_cites.jsonl")).unwrap();
        assert!(String::from_utf8_lossy(&cites_v1).contains("\"deleted\""));

        // 2) 무변경 웜 실행 (INV-10 음성 대조) -> 스테이지 경유 원자 복원 히트 및 바이트 0-Diff
        let (sum_warm, hit1) =
            run_trty_cached(&dirs, laws_s, refs_s, &out_warm, Some(&cache_dir)).unwrap();
        assert!(hit1);
        assert_eq!(sum_warm.dumps(), sum_cold.dumps());
        assert_eq!(
            fs::read(out_warm.join("treaty_cites.jsonl")).unwrap(),
            cites_v1
        );

        // 3) 심볼릭 링크 대상(또는 파일) 원문 수정 (INV-10 양성 대조) -> trty_input_sha 변경·캐시 미스·0-Diff
        let updated_xml = mk_xml("제2조 협력\n정상 현행 조문 본문");
        fs::write(&target_xml, &updated_xml).unwrap();
        #[cfg(not(unix))]
        fs::write(&linked_in_trty, &updated_xml).unwrap();

        let out_after_edit = dir.join("out_after_edit");
        let out_ref_edit = dir.join("out_ref_edit");
        let (sum_edit, hit2) =
            run_trty_cached(&dirs, laws_s, refs_s, &out_after_edit, Some(&cache_dir)).unwrap();
        assert!(
            !hit2,
            "심볼릭 링크된 조약 XML 변경 시 ktrty 캐시가 반드시 무효화되어야 함"
        );
        let sum_ref = run_trty(&dirs, laws_s, refs_s, &out_ref_edit).unwrap();
        assert_eq!(sum_edit.dumps(), sum_ref.dumps());
        assert_eq!(
            fs::read(out_after_edit.join("treaty_cites.jsonl")).unwrap(),
            fs::read(out_ref_edit.join("treaty_cites.jsonl")).unwrap()
        );
        assert!(
            !fs::read_to_string(out_after_edit.join("treaty_cites.jsonl"))
                .unwrap()
                .contains("\"deleted\"")
        );

        // 4) 필수 산출물(treaty_cites.jsonl)이 빠진 빈 파일 팩 또는 깨진 팩 주입 시 공허 통과 없이 재계산 폴백 (INV-03/INV-07)
        let in_sha = trty_input_sha(&dirs, laws_s, refs_s).unwrap();
        let sig =
            crate::subpass_cache::subpass_key("ktrty", env!("KLAW_TABLES_SUB_KTRTY_HASH"), &in_sha);
        let bad_pack = crate::subpass_cache::SubpassPack {
            summary_json: "{\"treaties\":0}".into(),
            extra_jsons: Vec::new(),
            mods: Vec::new(),
            warnings: Vec::new(),
            files: Vec::new(),
        };
        crate::subpass_cache::store_subpass(
            &cache_dir.join("tables_v1"),
            "ktrty",
            &sig,
            &bad_pack.encode().unwrap(),
        )
        .unwrap();
        let out_healed = dir.join("out_healed");
        let (sum_healed, hit3) =
            run_trty_cached(&dirs, laws_s, refs_s, &out_healed, Some(&cache_dir)).unwrap();
        assert!(!hit3, "필수 산출물이 누락된 팩은 히트 처리되면 안 됨");
        assert_eq!(sum_healed.dumps(), sum_ref.dumps());
        assert_eq!(
            fs::read(out_healed.join("treaty_cites.jsonl")).unwrap(),
            fs::read(out_ref_edit.join("treaty_cites.jsonl")).unwrap()
        );

        // 5) Unix 깨진 심볼릭 링크 및 디렉터리 순환 시 trty_input_sha == None (과잉 무효화)
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                dir.join("nonexistent_target.xml"),
                trty_dir.join("broken.xml"),
            )
            .unwrap();
            assert_eq!(
                trty_input_sha(&dirs, laws_s, refs_s),
                None,
                "깨진 심볼릭 링크가 있으면 trty_input_sha 는 None 을 반환해야 함"
            );
            fs::remove_file(trty_dir.join("broken.xml")).unwrap();

            std::os::unix::fs::symlink(&trty_dir, trty_dir.join("cycle_self")).unwrap();
            assert_eq!(
                trty_input_sha(&dirs, laws_s, refs_s),
                None,
                "심볼릭 링크 순환 디렉터리가 있으면 trty_input_sha 는 무한 루프 없이 None 을 반환해야 함"
            );
            let out_cycle = dir.join("out_cycle");
            let cycle_err =
                run_trty_cached(&dirs, laws_s, refs_s, &out_cycle, Some(&cache_dir)).unwrap_err();
            assert!(
                cycle_err.contains("순환"),
                "비캐시 폴백 실행에서도 심볼릭 링크 순환을 즉시 감지해 오류를 반환해야 함: {cycle_err}"
            );
            fs::remove_file(trty_dir.join("cycle_self")).unwrap();
        }
        // Unix 비-XML 깨진 심볼릭 링크 무시 + 캐시 활성(콜드 미스 -> 웜 히트) 대조 검증 (INV-05/INV-10, #51 N1)
        #[cfg(unix)]
        {
            let broken_note = trty_dir.join("readme_dangling.bak");
            std::os::unix::fs::symlink(dir.join("missing_note.txt"), &broken_note).unwrap();
            assert!(
                trty_input_sha(&dirs, laws_s, refs_s).is_some(),
                "깨진 비-XML 심볼릭 링크는 trty_input_sha 캐시를 비활성화하지 않아야 함"
            );
            let cache_nonxml = dir.join("cache_nonxml_sym");
            let out_nonxml_cold = dir.join("out_nonxml_cold");
            let out_nonxml_warm = dir.join("out_nonxml_warm");
            let (sum_nx_cold, hit_nx_cold) =
                run_trty_cached(&dirs, laws_s, refs_s, &out_nonxml_cold, Some(&cache_nonxml))
                    .expect(
                        "깨진 비-XML 심볼릭 링크가 있어도 콜드 실행 및 캐시 저장이 성공해야 함",
                    );
            assert!(!hit_nx_cold);
            let (sum_nx_warm, hit_nx_warm) =
                run_trty_cached(&dirs, laws_s, refs_s, &out_nonxml_warm, Some(&cache_nonxml))
                    .expect("깨진 비-XML 심볼릭 링크가 있어도 웜 캐시 히트가 성립해야 함");
            assert!(
                hit_nx_warm,
                "깨진 비-XML 심볼릭 링크가 있어도 콜드 후 웜 캐시 히트가 성립해야 함"
            );
            assert_eq!(sum_nx_cold.dumps(), sum_nx_warm.dumps());
            fs::remove_file(&broken_note).unwrap();
        }

        // 죽은 스테이지(pid=0) 정리 및 살아 있는 타 프로세스 스테이지 보존 대조 검증 (INV-07/INV-10, #51 N2)
        #[cfg(unix)]
        let mut live_child = std::process::Command::new("sh")
            .args(["-c", "sleep 10"])
            .spawn()
            .unwrap();
        #[cfg(windows)]
        let mut live_child = std::process::Command::new("cmd")
            .args(["/C", "ping -n 11 127.0.0.1 >NUL"])
            .spawn()
            .unwrap();
        let live_pid = live_child.id();
        assert_ne!(live_pid, std::process::id());
        let live_stage = out_warm.join(format!("._ktrty_stage.{live_pid}.7.tmp"));
        let dead_stage = out_warm.join("._ktrty_stage.0.0.tmp");
        fs::create_dir_all(&live_stage).unwrap();
        fs::create_dir_all(&dead_stage).unwrap();

        #[cfg(target_os = "linux")]
        assert!(
            !is_dead_stage_owner_with_age(
                live_pid,
                Some(STALE_STAGE_MAX_AGE + std::time::Duration::from_secs(30))
            ),
            "Linux /proc/<pid> 가 보이는 장시간 실행 프로세스는 STALE_STAGE_MAX_AGE 경과 후에도 보호되어야 함"
        );

        let (_, hit_clean) =
            run_trty_cached(&dirs, laws_s, refs_s, &out_warm, Some(&cache_dir)).unwrap();
        assert!(hit_clean);
        assert!(
            !dead_stage.exists(),
            "죽은 프로세스 스테이지(pid=0)는 정리되어야 함"
        );
        assert!(
            live_stage.exists(),
            "살아 있는 타 프로세스(pid={live_pid})의 스테이지 디렉터리는 보존되어야 함"
        );
        let _ = live_child.kill();
        let _ = live_child.wait();
        // hidepid / 타 PID 네임스페이스 공유 볼륨 안전성: /proc/<pid> 가 보이지 않아도 신선한 스테이지는 즉시 지우지 않고 보류
        assert!(
            !is_dead_stage_owner_with_age(live_pid, Some(std::time::Duration::from_secs(5))),
            "/proc/<pid> 미노출 환경(hidepid·타 PID 네임스페이스) 보호를 위해 신선한 스테이지는 보류되어야 함"
        );
        assert!(
            is_dead_stage_owner_with_age(live_pid, Some(STALE_STAGE_MAX_AGE)),
            "종료되어 /proc/<pid> 가 없고 STALE_STAGE_MAX_AGE 이상 경과한 스테이지는 정리 대상으로 판정되어야 함"
        );
        let (_, hit_fresh_after_exit) =
            run_trty_cached(&dirs, laws_s, refs_s, &out_warm, Some(&cache_dir)).unwrap();
        assert!(hit_fresh_after_exit);
        assert!(
            live_stage.exists(),
            "방금 생성된 스테이지는 hidepid/PID 네임스페이스 보호 유예 시간 동안 보존되어야 함"
        );
        #[cfg(target_os = "linux")]
        {
            let stale_time = std::time::SystemTime::now()
                - STALE_STAGE_MAX_AGE
                - std::time::Duration::from_secs(10);
            File::open(&live_stage)
                .and_then(|f| f.set_modified(stale_time))
                .expect("Linux 스테이지 디렉터리 mtime 역산 설정 성공");
            let (_, hit_stale_after_exit) =
                run_trty_cached(&dirs, laws_s, refs_s, &out_warm, Some(&cache_dir)).unwrap();
            assert!(hit_stale_after_exit);
            assert!(
                !live_stage.exists(),
                "종료된 자식 프로세스(pid={live_pid})의 스테이지가 STALE_STAGE_MAX_AGE 경과 시 정리되어야 함"
            );
        }
        let _ = fs::remove_dir_all(&live_stage);

        // 복원 대상 경로에 비일반 파일(예: 디렉터리)이 있을 때 교체 시작 전 안전 중단 및 기존 파일 보존 검증
        let out_conflict = dir.join("out_conflict");
        fs::create_dir_all(out_conflict.join("treaty_cites.jsonl")).unwrap();
        let conflict_err = restore_ktrty_pack_staged(
            &out_conflict,
            &[("treaty_cites.jsonl".to_string(), b"{}\n".to_vec())],
        )
        .unwrap_err();
        assert!(conflict_err.contains("일반 파일이 아님"));

        let _ = fs::remove_dir_all(&dir);
    }

    /// INV-10: `trty_input_sha`가 파일 스트리밍(`update_sha256_file`, 64 KiB 루프)과 최종
    /// `{b:02x}` 인코딩을 거쳐 64자 zero-padded 소문자 hex를 내는지 고정한다.
    /// 경로 문자열이 해시에 들어가므로, 실행 환경 경로에 무관하게 최종 다이제스트에 선행 0
    /// 바이트가 있는 고정 입력을 파일 내용 변형으로 결정적으로 찾는다.
    #[test]
    fn inv10_trty_input_sha_pins_zero_padded_64_char_lowercase_hex() {
        use sha2::{Digest, Sha256};
        let dir = std::env::temp_dir().join(format!("klaw_ktrty_hex76_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let tdir = dir.join("treaties");
        fs::create_dir_all(&tdir).unwrap();

        let laws = dir.join("laws.jsonl");
        let refs = dir.join("refs.jsonl");
        let t1 = tdir.join("t1.xml");
        let t2 = tdir.join("t2.xml");
        // refs 65537B('a')는 선행 0x00 바이트 해시, t2 65536B는 64 KiB 고정 버퍼 경계.
        let refs_content = vec![b'a'; 65537];
        let t2_content = vec![b'a'; 65536];
        fs::write(&refs, &refs_content).unwrap();
        fs::write(&t2, &t2_content).unwrap();

        let laws_s = laws.to_string_lossy().into_owned();
        let refs_s = refs.to_string_lossy().into_owned();
        let dirs = vec![tdir.to_string_lossy().into_owned()];

        // 독립 재현: 파일 해시는 전체 버퍼 1회 다이제스트(64 KiB 청크 루프와 다른 경로),
        // 최종 hex는 니블 조회표로 인코딩한다.
        let hex_lower = |bytes: &[u8]| -> String {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let mut s = String::with_capacity(bytes.len() * 2);
            for &b in bytes {
                s.push(HEX[(b >> 4) as usize] as char);
                s.push(HEX[(b & 0x0f) as usize] as char);
            }
            s
        };
        let sha = |content: &[u8]| -> Vec<u8> { Sha256::digest(content).to_vec() };

        let mut chosen_want: Option<String> = None;
        for i in 0..64u32 {
            let content = if i == 0 {
                b"abc".to_vec()
            } else {
                format!("abc-{i}").into_bytes()
            };
            fs::write(&laws, &content).unwrap();
            fs::write(&t1, &content).unwrap();
            let mut h = Sha256::new();
            h.update(b"klaw-tables-ktrty-input-v2\0");
            let inputs: [(&str, &[u8]); 2] = [(&laws_s, &content), (&refs_s, &refs_content)];
            for (fp, bytes) in inputs {
                h.update((fp.len() as u64).to_le_bytes());
                h.update(fp.as_bytes());
                h.update(sha(bytes));
            }
            h.update((dirs.len() as u64).to_le_bytes());
            h.update((dirs[0].len() as u64).to_le_bytes());
            h.update(dirs[0].as_bytes());
            let entries: [(&str, &[u8]); 2] = [("t1.xml", &content), ("t2.xml", &t2_content)];
            h.update((entries.len() as u64).to_le_bytes());
            for (rel, bytes) in entries {
                h.update((rel.len() as u64).to_le_bytes());
                h.update(rel.as_bytes());
                h.update(sha(bytes));
            }
            let digest: [u8; 32] = h.finalize().into();
            if digest.iter().any(|&b| b < 0x10) {
                chosen_want = Some(hex_lower(&digest));
                break;
            }
        }
        let want = chosen_want
            .expect("64회 내용 변형 안에서 선행 0 바이트를 포함한 고정 픽스처를 찾지 못함");

        let got = trty_input_sha(&dirs, &laws_s, &refs_s).expect("trty_input_sha");
        assert_eq!(got.len(), 64, "trty_input_sha hex 길이 64 위반: {got}");
        assert!(
            got.bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
            "trty_input_sha 소문자 hex 64자 위반: {got}"
        );
        assert_eq!(got, want, "trty_input_sha 고정 기대값과 불일치");

        let _ = fs::remove_dir_all(&dir);
    }
}
