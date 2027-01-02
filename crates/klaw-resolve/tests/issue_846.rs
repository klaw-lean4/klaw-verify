//! #846 klaw-resolve 인용 보조 표시 회귀 시험.
//!
//! `alts` 후보 상한 제거 · 빈 `alts: []` 직렬화 제거 · 괄호 안 사슬 모호 표시(`amb`) 보존을 고정한다.

use klaw_resolve::{resolve_one, Art, ArtHead, Ctx, Extra, Law, LawHead, PInt};

fn p(v: i64) -> PInt {
    PInt::small(v)
}

fn ctx_of(laws: &[(&str, &str, &str, &[i64])]) -> Ctx {
    let mut c = Ctx::default();
    for (id, kind, name, codes) in laws {
        c.add(&LawHead {
            id: id.to_string(),
            kind: kind.to_string(),
            name: name.to_string(),
            org: String::new(),
            context: true,
            articles: codes
                .iter()
                .map(|k| ArtHead {
                    code: p(*k),
                    deleted: false,
                    future: false,
                })
                .collect(),
            expired: Vec::new(),
        });
    }
    c.finish();
    c
}

fn law(id: &str, name: &str, articles: Vec<Art>) -> Law {
    Law {
        id: id.to_string(),
        name: name.to_string(),
        doc: String::new(),
        own_name: None,
        org: String::new(),
        context: false,
        annex_known: true,
        alias_text: String::new(),
        kind: String::new(),
        old_version: false,
        effective: String::new(),
        doc_date: String::new(),
        mst: String::new(),
        prom_date: String::new(),
        articles,
        expired: Vec::new(),
    }
}

fn art(code: i64, text: &str) -> Art {
    Art {
        code: p(code),
        text: text.to_string(),
        deleted: false,
        paras: vec![],
        own_name: None,
        future: false,
    }
}

fn one(text: &str) -> Law {
    law(
        "T",
        "시험법",
        vec![art(1000, &format!("제1조(목적) {}", text))],
    )
}

fn alts_of(r: &klaw_resolve::Ref) -> Option<Vec<String>> {
    r.extra.iter().find_map(|e| match e {
        Extra::Alts(v) => Some(v.clone()),
        _ => None,
    })
}

#[test]
fn alt_laws_keeps_all_candidates_without_cap() {
    let ctx = ctx_of(&[("G", "법률", "갑법", &[1000])]);
    let out = resolve_one(
        &one("「갑법」 제1조에 따른다. 「을법」 제1조에 따른다. 「병법」 제1조에 따른다. 「정법」 제1조에 따른다. 「무법」 제1조에 따른다. 제9조에 따른다."),
        &ctx,
    );
    let last = out.refs.last().unwrap();
    // 마지막 제9조는 명시 대상이 없어 자기 법령(시험법)이 기본 대상이고, 앞선 다섯 법령이 후보가 된다.
    assert_eq!(last.dst.as_deref(), Some("T"));
    let alts = alts_of(last).expect("alts 가 있어야 함");
    assert_eq!(alts.len(), 5, "후보가 4개로 잘리면 안 된다: {alts:?}");
    assert_eq!(alts, vec!["무법", "정법", "병법", "을법", "갑법"]);
}

#[test]
fn defaulted_ref_without_candidates_omits_empty_alts() {
    let ctx = Ctx::default();
    let out = resolve_one(&one("제9조에 따른다."), &ctx);
    let r = &out.refs[0];
    assert_eq!(r.dst.as_deref(), Some("T"));
    assert!(
        alts_of(r).is_none(),
        "후보가 없으면 Extra::Alts 를 만들지 않는다"
    );
    let mut s = String::new();
    klaw_resolve::write_ref(&mut s, "T", "시험법", r);
    assert!(
        !s.contains("\"alts\""),
        "빈 alts 가 직렬화되면 안 된다: {s}"
    );
}

#[test]
fn paren_list_ambiguity_keeps_amb_and_own_law_alt() {
    let ctx = ctx_of(&[("G", "법률", "갑법", &[1000, 5000, 6000])]);
    let out = resolve_one(&one("「갑법」（제5조 및 제6조）에 따른다."), &ctx);
    assert_eq!(
        out.refs.len(),
        2,
        "{:?}",
        out.refs
            .iter()
            .map(|r| (&r.dst, r.dst_art))
            .collect::<Vec<_>>()
    );
    let second = &out.refs[1];
    assert!(
        second
            .extra
            .iter()
            .any(|e| matches!(e, Extra::Amb("paren_list"))),
        "괄호 안 사슬 인용은 amb 표시를 남긴다"
    );
    assert_eq!(
        alts_of(second).as_deref(),
        Some(["시험법".to_string()].as_slice())
    );
}
