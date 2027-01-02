//! #861 klaw-resolve 인용 해소 경계 회귀 시험.
//!
//! 머리말 오인 · 약칭 소급/범위 · 병렬 준용/범위 · 하위법령/자기 지시 · 가지번호 경계 ·
//! 별표/별지 경계 · 목 표기 경계 · 괄호 병렬/제목 괄호 · `--annex` 잔류와 probe 줄 대응을 고정한다.

use klaw_resolve::{
    annex_scan, resolve_one, Art, ArtHead, Ctx, Extra, Item, Law, LawHead, PInt, Para, Ref, Sub,
};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

fn std_ctx() -> Ctx {
    ctx_of(&[
        ("G", "법률", "갑법", &[1000, 3000, 5000, 6000, 7000, 9000]),
        ("E", "법률", "을법", &[1000, 3000, 5000, 6000, 7000, 9000]),
        ("GA", "법률", "건축법", &[1000, 3000, 5000]),
        ("GA2", "대통령령", "건축법 시행령", &[1000, 3000, 5000]),
        ("GA3", "부령", "건축법 시행규칙", &[1000, 3000, 5000]),
        ("J", "조례", "갑조례", &[5000]),
    ])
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

fn art(code: i64, text: &str, paras: Vec<Para>) -> Art {
    Art {
        code: p(code),
        text: text.to_string(),
        deleted: false,
        paras,
        own_name: None,
        future: false,
    }
}

fn para(no: i64, text: &str) -> Para {
    Para {
        no: p(no),
        text: text.to_string(),
        deleted: false,
        items: vec![],
    }
}

fn para_items(no: i64, text: &str, items: Vec<Item>) -> Para {
    Para {
        no: p(no),
        text: text.to_string(),
        deleted: false,
        items,
    }
}

fn item(no: i64, text: &str) -> Item {
    Item {
        no: p(no),
        text: text.to_string(),
        deleted: false,
        subs: vec![],
    }
}

fn sub(text: &str) -> Sub {
    Sub {
        text: text.to_string(),
        deleted: false,
    }
}

fn one(text: &str) -> Law {
    law(
        "T",
        "시험법",
        vec![art(1000, &format!("제1조(목적) {}", text), vec![])],
    )
}

fn has(r: &Ref, e: &Extra) -> bool {
    r.extra
        .iter()
        .any(|x| std::mem::discriminant(x) == std::mem::discriminant(e))
}

fn triples(out: &klaw_resolve::LawOut) -> Vec<(Option<&str>, i64, i64, i64, i64)> {
    out.refs
        .iter()
        .map(|r| {
            (
                r.dst.as_deref(),
                r.dst_art,
                r.dst_para,
                r.dst_item,
                r.dst_mok,
            )
        })
        .collect()
}

fn annex_vals(l: &Law) -> Vec<(i64, i64)> {
    annex_scan(l)
        .expect("annex_scan")
        .unwrap_or_default()
        .into_iter()
        .map(|a| {
            let v = match a.annex {
                klaw_xml::py::Int::Small(v) => v,
                klaw_xml::py::Int::Big(ref s) => panic!("큰 값: {s}"),
            };
            (a.kind, v)
        })
        .collect()
}

// ---------------------------------------------------------------- 1. 머리말

#[test]
fn heading_first_citation_to_other_article_is_not_stripped_as_title() {
    let ctx = std_ctx();
    // `제1조(목적) 제5조제1항에 따라 정한다.` — 예전에는 제5조를 머리말로 벗겨 자기 제1조제1항이 됐다.
    let out = resolve_one(&one("제5조제1항에 따라 정한다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("T"), 5000, 1, 0, 0)],
        "{:?}",
        triples(&out)
    );

    // `제3조에 따라 정한다.` — 예전에는 인용 자체가 사라졌다.
    let out = resolve_one(&one("제3조에 따라 정한다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("T"), 3000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );

    // `제3조의2에 따라 정한다.`
    let out = resolve_one(&one("제3조의2에 따라 정한다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("T"), 3002, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );

    // `제3조(제목)에 따라 정한다.` — 괄호를 제목으로 보고 제3조 인용은 남긴다.
    let out = resolve_one(&one("제3조(제목)에 따라 정한다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("T"), 3000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );

    // 자기 머리말(`제1조(목적)`)은 여전히 벗겨 자기 조 인용을 만들지 않는다.
    let l = law(
        "T",
        "시험법",
        vec![art(1000, "제1조(목적) 이 법은 제3조에 따른다.", vec![])],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("T"), 3000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );
}

// ---------------------------------------------------------------- 2. 약칭

#[test]
fn alias_redefinition_applies_only_after_its_own_position_in_the_same_unit() {
    let ctx = std_ctx();
    // 같은 항(단위) 안에서 앞의 사용은 옛 대상(갑법), 재정의 뒤의 사용은 새 대상(을법)이어야 한다.
    let l = law(
        "T",
        "시험법",
        vec![art(
            1000,
            "제1조(목적) 이 법은 시험을 목적으로 한다.",
            vec![para(
                1,
                "「갑법」을 이하 \"기준법\"이라 한다. 기준법 제5조에 따른다. 「을법」을 이하 \"기준법\"이라 한다. 기준법 제6조에 따른다.",
            )],
        )],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 5000, 0, 0, 0), (Some("E"), 6000, 0, 0, 0)],
        "같은 항 안 재정의가 앞선 사용까지 덮었다: {:?}",
        triples(&out)
    );
}

#[test]
fn compound_alias_redefinition_clears_the_old_alternative_list() {
    let ctx = std_ctx();
    let out = resolve_one(
        &one(
            "「갑법」 및 「을법」을 이하 \"양 법\"이라 한다. 양 법 제5조에 따른다. 「건축법」을 이하 \"양 법\"이라 한다. 양 법 제6조에 따른다.",
        ),
        &ctx,
    );
    assert_eq!(
        triples(&out),
        vec![
            (Some("G"), 5000, 0, 0, 0),
            (Some("E"), 5000, 0, 0, 0),
            (Some("GA"), 6000, 0, 0, 0),
        ],
        "재정의 뒤에도 옛 나머지 법령(을법)이 함께 나갔다: {:?}",
        triples(&out)
    );
}

#[test]
fn alias_scope_stops_at_the_end_of_the_article_or_paragraph() {
    let ctx = std_ctx();
    // 이 조에서: 제1조 안의 사용만 갑법으로 잇고, 제3조의 사용은 잇지 않는다(버려진다).
    let l = law(
        "T",
        "시험법",
        vec![
            art(
                1000,
                "제1조(목적) 「갑법」(이하 이 조에서 \"기준법\"이라 한다) 기준법 제5조에 따른다.",
                vec![],
            ),
            art(3000, "제3조(목적) 기준법 제5조에 따른다.", vec![]),
        ],
    );
    let out = resolve_one(&l, &ctx);
    assert!(
        out.refs
            .iter()
            .all(|r| r.dst.as_deref() == Some("G") && r.src_art.v == 1000),
        "이 조 범위 밖 제3조까지 약칭이 이어졌다: {:?}",
        out.refs
            .iter()
            .map(|r| (r.src_art.v, r.dst.clone(), r.dst_art))
            .collect::<Vec<_>>()
    );
    assert_eq!(triples(&out), vec![(Some("G"), 5000, 0, 0, 0)]);

    // 이 항에서: 제1항 안의 사용만 잇고, 제2항의 사용은 잇지 않는다.
    let l = law(
        "T",
        "시험법",
        vec![art(
            1000,
            "제1조(목적) 이 법은 시험을 목적으로 한다.",
            vec![
                para(
                    1,
                    "「갑법」(이하 이 항에서 \"기준법\"이라 한다) 기준법 제5조에 따른다.",
                ),
                para(2, "기준법 제5조에 따른다."),
            ],
        )],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 5000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );

    // 이 장에서: 입력에 장 경계가 없어 보수적으로 그 조 밖으로 잇지 않는다.
    let l = law(
        "T",
        "시험법",
        vec![
            art(
                1000,
                "제1조(목적) 「갑법」(이하 이 장에서 \"기준법\"이라 한다) 기준법 제5조에 따른다.",
                vec![],
            ),
            art(3000, "제3조(목적) 기준법 제6조에 따른다.", vec![]),
        ],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 5000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );

    // 범위 밖에서 같은 별칭을 다시 문서 전체로 정의하지 않았다면 이후 조에서 쓰이지 않는다.
    // (문서 전체 정의가 있으면 범위 정의가 끝난 뒤 다시 그 정의로 돌아온다.)
    let l = law(
        "T",
        "시험법",
        vec![
            art(1000, "제1조(목적) 「갑법」을 이하 \"기준법\"이라 한다.", vec![]),
            art(3000, "제3조(목적) 「갑법」(이하 이 조에서 \"임시\"라 한다) 임시 제5조와 기준법 제6조에 따른다.", vec![]),
            art(5000, "제5조(목적) 임시 제5조에 따른다.", vec![]),
        ],
    );
    let out = resolve_one(&l, &ctx);
    let per_art: Vec<(i64, Option<String>, i64)> = out
        .refs
        .iter()
        .map(|r| (r.src_art.v, r.dst.clone(), r.dst_art))
        .collect();
    // 제3조: 범위 약칭 `임시`는 이 조 안에서만 갑법으로 잇고, 문서 전체 약칭 `기준법`은 갑법으로 돌아온다.
    // 제5조: `임시` 범위가 끝났으니 갑법으로 잇지 않고 보통의 자기 법령 기본값(시험법)으로 둔다.
    assert_eq!(
        per_art,
        vec![
            (3000, Some("G".into()), 5000),
            (3000, Some("G".into()), 6000),
            (5000, Some("T".into()), 5000),
        ],
        "범위 약칭이 끝난 뒤 문서 전체 약칭(기준법→갑법)으로 돌아와야 한다: {:?}",
        per_art
    );
}

#[test]
fn single_alias_without_parentheses_and_particle_before_parentheses_are_collected() {
    let ctx = std_ctx();
    let out = resolve_one(
        &one("「갑법」을 이하 \"기준법\"이라 한다. 기준법 제5조에 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 5000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );

    let out = resolve_one(
        &one("「갑법」을(이하 \"기준법\"이라 한다) 기준법 제5조에 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 5000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );
}

// ---------------------------------------------------------------- 3. 병렬·괄호 병렬 준용/범위 · 사슬

#[test]
fn parallel_citations_receive_junyong_edges_and_subs() {
    let ctx = std_ctx();
    let out = resolve_one(
        &one("「갑법」 및 「을법」 제5조를 준용한다. 이 경우 \"위원장\"은 \"시장\"으로 본다."),
        &ctx,
    );
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 5000, 0, 0, 0), (Some("E"), 5000, 0, 0, 0)]
    );
    assert_eq!(
        out.junyong.len(),
        2,
        "갑법·을법 모두 준용 간선이어야 한다: {:?}",
        out.junyong
    );
    let subs = vec![["위원장".to_string(), "시장".to_string()]];
    for &i in &out.junyong {
        let s = out.refs[i].extra.iter().find_map(|e| match e {
            Extra::Subs(v) => Some(v.clone()),
            _ => None,
        });
        assert_eq!(s, Some(subs.clone()), "준용 간선에 subs 누락");
    }
}

#[test]
fn parenthesized_unit_list_receives_junyong_edges() {
    let ctx = std_ctx();
    let out = resolve_one(
        &one("「갑법」 제3조(제1항·제2항)을 준용한다. 이 경우 \"위원장\"은 \"시장\"으로 본다."),
        &ctx,
    );
    let t = triples(&out);
    assert!(
        t.contains(&(Some("G"), 3000, 1, 0, 0)) && t.contains(&(Some("G"), 3000, 2, 0, 0)),
        "{t:?}"
    );
    assert_eq!(
        out.junyong.len(),
        3,
        "괄호 안 항들도 준용 간선이어야 한다: {:?}",
        out.junyong
    );
    let mut j = out.junyong.clone();
    j.sort_unstable();
    assert_eq!(j, vec![0, 1, 2]);
}

#[test]
fn parallel_range_expands_for_every_parallel_law_in_order() {
    let ctx = std_ctx();
    let out = resolve_one(
        &one("「갑법」 및 「을법」 제5조부터 제7조까지에 따른다."),
        &ctx,
    );
    let pairs: Vec<(Option<&str>, i64)> = out
        .refs
        .iter()
        .map(|r| (r.dst.as_deref(), r.dst_art))
        .collect();
    let want: Vec<(Option<&str>, i64)> = vec![
        (Some("G"), 5000),
        (Some("E"), 5000),
        (Some("G"), 6000),
        (Some("G"), 7000),
        (Some("E"), 6000),
        (Some("E"), 7000),
    ];
    assert_eq!(pairs, want, "{pairs:?}");
    let mids: Vec<usize> = out
        .refs
        .iter()
        .enumerate()
        .filter(|(_, r)| r.extra.iter().any(|e| matches!(e, Extra::Range)))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(mids, vec![2, 4], "가운데 조에만 range 표시");

    // 한 법령 범위는 제5조, 제6조, 제7조 순서로 나온다(예전에는 5,7,6).
    let out = resolve_one(&one("「갑법」 제5조부터 제7조까지에 따른다."), &ctx);
    assert_eq!(
        out.refs.iter().map(|r| r.dst_art).collect::<Vec<_>>(),
        vec![5000, 6000, 7000],
        "범위 전개 순서"
    );
    assert!(has(&out.refs[1], &Extra::Range));
}

#[test]
fn dropped_out_of_range_citation_still_passes_its_law_to_the_next_chained_citation() {
    let ctx = std_ctx();
    for text in [
        "「갑법」 제5조제101항 및 제6조에 따른다.",
        "「갑법」 제9999조 및 제6조에 따른다.",
    ] {
        let out = resolve_one(&one(text), &ctx);
        assert_eq!(
            triples(&out),
            vec![(Some("G"), 6000, 0, 0, 0)],
            "{text}: {:?}",
            triples(&out)
        );
    }
}

// ---------------------------------------------------------------- 4. 하위법령·자기 지시

#[test]
fn explicit_named_bureyong_is_not_replaced_by_own_rule() {
    let ctx = std_ctx();
    // 문맥에 없는 행정안전부령: 자기 시행규칙(건축법 시행규칙)으로 바뀌지 않는다.
    let out = resolve_one(
        &law(
            "T",
            "건축법",
            vec![art(
                1000,
                "제1조(목적) 행정안전부령 제5조에 따른다.",
                vec![],
            )],
        ),
        &ctx,
    );
    assert_eq!(out.refs.len(), 1);
    assert_eq!(out.refs[0].dst_name, "행정안전부령");
    assert_eq!(
        out.refs[0].dst, None,
        "명시 타 부령이 자기 규칙으로 대체됐다"
    );

    // 문맥에 있으면 그 부령으로 잇는다.
    let ctx2 = ctx_of(&[
        ("GA3", "부령", "건축법 시행규칙", &[1000]),
        ("H", "부령", "행정안전부령", &[5000]),
    ]);
    let out = resolve_one(
        &law(
            "T",
            "건축법",
            vec![art(
                1000,
                "제1조(목적) 행정안전부령 제5조에 따른다.",
                vec![],
            )],
        ),
        &ctx2,
    );
    assert_eq!(triples(&out), vec![(Some("H"), 5000, 0, 0, 0)]);
}

#[test]
fn relative_subordinate_tokens_resolve_to_parent_laws_or_are_skipped() {
    let ctx = std_ctx();
    let build = |name: &str, text: &str| {
        law(
            "T",
            name,
            vec![art(1000, &format!("제1조(목적) {text}"), vec![])],
        )
    };
    // 맨 부령 → 부령 키(시행규칙)
    let out = resolve_one(&build("건축법", "부령 제5조에 따른다."), &ctx);
    assert_eq!(triples(&out), vec![(Some("GA3"), 5000, 0, 0, 0)]);
    // 맨 대통령령 → 모 시행령
    let out = resolve_one(&build("건축법", "대통령령 제5조에 따른다."), &ctx);
    assert_eq!(triples(&out), vec![(Some("GA2"), 5000, 0, 0, 0)]);
    // 시행규칙 본문의 시행령 → 모 시행령
    let out = resolve_one(&build("건축법 시행규칙", "시행령 제5조에 따른다."), &ctx);
    assert_eq!(triples(&out), vec![(Some("GA2"), 5000, 0, 0, 0)]);

    // 상위 법령 키가 없는 이 영·이 규칙·이 조례는 자기 조로 단정하지 않고 건너뛴다.
    let out = resolve_one(&build("건축법", "이 영 제5조에 따른다."), &ctx);
    assert!(out.refs.is_empty(), "법률의 이 영: {:?}", triples(&out));
    let out = resolve_one(&build("건축법", "이 규칙 제5조에 따른다."), &ctx);
    assert!(out.refs.is_empty(), "법률의 이 규칙: {:?}", triples(&out));
    let out = resolve_one(&build("건축법 시행규칙", "이 조례 제5조에 따른다."), &ctx);
    assert!(
        out.refs.is_empty(),
        "시행규칙의 이 조례: {:?}",
        triples(&out)
    );

    // 같은 문서의 이 영은 모 시행령으로 잇는다(기존 규칙 유지).
    let out = resolve_one(&build("건축법 시행규칙", "이 영 제5조에 따른다."), &ctx);
    assert_eq!(triples(&out), vec![(Some("GA2"), 5000, 0, 0, 0)]);

    // 법 본문의 `법`, 조례 본문의 `조례` 자기 참조는 자기 조로 풀린다.
    let out = resolve_one(&build("건축법", "법 제5조에 따른다."), &ctx);
    assert_eq!(triples(&out), vec![(Some("T"), 5000, 0, 0, 0)]);
    let out = resolve_one(&build("갑조례", "조례 제5조에 따른다."), &ctx);
    assert_eq!(triples(&out), vec![(Some("T"), 5000, 0, 0, 0)]);
}

#[test]
fn possessive_particle_resolves_and_sentence_end_does_not_over_link() {
    let ctx = std_ctx();
    let out = resolve_one(&one("갑법의 제5조에 따른다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 5000, 0, 0, 0)],
        "소유격 갑법의 제5조: {:?}",
        triples(&out)
    );

    let out = resolve_one(
        &one("「갑법」을 이하 \"기준법\"이라 한다. 기준법의 제5조에 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 5000, 0, 0, 0)],
        "소유격 기준법의 제5조: {:?}",
        triples(&out)
    );

    // `갑법. 제5조` — 문장이 끝났으니 갑법 인용으로 잇지 않는다(자기 법령 기본값).
    let out = resolve_one(&one("갑법. 제5조에 따른다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("T"), 5000, 0, 0, 0)],
        "문장 끝 과잉 연결: {:?}",
        triples(&out)
    );
}

// ---------------------------------------------------------------- 5. 가지번호 경계

#[test]
fn branch_numbers_must_be_below_1000_and_overflowing_parentheses_do_not_panic_or_wrap() {
    let ctx = std_ctx();
    let out = resolve_one(&one("「갑법」 제5조의1000에 따른다."), &ctx);
    assert!(
        out.refs.is_empty(),
        "제5조의1000 이 제6조가 됐다: {:?}",
        triples(&out)
    );
    let out = resolve_one(&one("「갑법」 제5조제1호의1000에 따른다."), &ctx);
    assert!(
        out.refs.is_empty(),
        "제1호의1000 이 제2호가 됐다: {:?}",
        triples(&out)
    );
    let out = resolve_one(&one("「갑법」 제3조(제9999999999999999999호)"), &ctx);
    assert!(
        out.refs.iter().all(|r| r.dst_item >= 0),
        "음수 dst_item: {:?}",
        triples(&out)
    );
    assert!(
        out.refs.iter().all(|r| r.dst_item == 0),
        "포화 호가 레코드가 됐다: {:?}",
        triples(&out)
    );
}

#[test]
fn branch_range_endpoints_keep_the_intermediate_main_units() {
    let ctx = std_ctx();
    let out = resolve_one(&one("「갑법」 제5조제1호부터 제3호의2까지에 따른다."), &ctx);
    let items: Vec<(i64, bool)> = out
        .refs
        .iter()
        .map(|r| {
            (
                r.dst_item,
                r.extra.iter().any(|e| matches!(e, Extra::Range)),
            )
        })
        .collect();
    assert_eq!(
        items,
        vec![(1000, false), (2000, true), (3000, true), (3002, false)],
        "{items:?}"
    );

    let out = resolve_one(
        &one("「갑법」 제5조제1항제1호부터 제3호의2까지에 따른다."),
        &ctx,
    );
    let items: Vec<i64> = out.refs.iter().map(|r| r.dst_item).collect();
    assert_eq!(items, vec![1000, 2000, 3000, 3002], "{items:?}");

    let vals = annex_vals(&one("별표 1부터 별표 3의2까지에 따른다."));
    assert_eq!(
        vals,
        vec![(1, 1000), (1, 2000), (1, 3000), (1, 3002)],
        "{vals:?}"
    );
}

#[test]
fn prev_ho_of_branched_item_points_to_its_main_number() {
    let ctx = std_ctx();
    let l = law(
        "T",
        "시험법",
        vec![art(
            1000,
            "제1조(목적) 이 법은 시험을 목적으로 한다.",
            vec![para_items(1, "", vec![item(1002, "전호에 따른다.")])],
        )],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("T"), 1000, 1, 1000, 0)],
        "제1호의2 의 전호: {:?}",
        triples(&out)
    );
}

// ---------------------------------------------------------------- 6. 별표·별지 경계

#[test]
fn wave_tilde_in_annex_b_and_c_is_a_range_not_a_branch_number() {
    let a = annex_vals(&one("별지 제1~3호서식에 따른다."));
    assert_eq!(a, vec![(2, 1000), (2, 2000), (2, 3000)], "{a:?}");
    let b = annex_vals(&one("서식 제1~3호에 따른다."));
    assert_eq!(b, vec![(2, 1000), (2, 2000), (2, 3000)], "{b:?}");
    // 기존의 가지번호 표기는 유지
    let c = annex_vals(&one("별지 제1-1호서식과 별표 1-1에 따른다."));
    assert_eq!(c, vec![(1, 1001), (2, 1001)], "{c:?}"); // 별표(1)를 별지·서식(2)보다 먼저 센다
}

#[test]
fn own_annex_references_by_이_법_or_own_name_are_not_dropped() {
    let ctx = std_ctx();
    let build = |name: &str, text: &str| {
        law(
            "T",
            name,
            vec![art(1000, &format!("제1조(목적) {text}"), vec![])],
        )
    };
    assert_eq!(
        annex_vals(&build("건축법", "이 법 별표 1에 따른다.")),
        vec![(1, 1000)]
    );
    assert_eq!(
        annex_vals(&build("시험법", "「시험법」 별표 1에 따른다.")),
        vec![(1, 1000)]
    );
    // 앞 문장의 」가 창에 남아도 문장 끝(. + 공백)에서 끊어 자기 별표로 낸다.
    assert_eq!(
        annex_vals(&build("건축법", "「갑법」 개정함. 별표 1에 따른다.")),
        vec![(1, 1000)]
    );
    // 다른 법의 별표는 계속 버리지 않는다(타법 가드 유지).
    assert!(annex_vals(&build("시험법", "「건축법」 별표 2에 따른다.")).is_empty());
    let _ = &ctx;
}

// ---------------------------------------------------------------- 7. 목 표기 경계

#[test]
fn spaced_mok_with_particle_chain_is_recognized() {
    let ctx = std_ctx();
    for tail in [
        "가 목인 경우에 따른다.",
        "가 목에서는 따른다.",
        "가 목으로의 따른다.",
        "가 목에게 따른다.",
        "가 목보다 따른다.",
    ] {
        let out = resolve_one(&one(&format!("「갑법」 제1조제1항제1호 {tail}")), &ctx);
        assert_eq!(
            triples(&out),
            vec![(Some("G"), 1000, 1, 1000, 1)],
            "{tail}: {:?}",
            triples(&out)
        );
    }
    let out = resolve_one(&one("「갑법」 제1조제1항제1호 가목인 경우에 따른다."), &ctx);
    assert_eq!(triples(&out), vec![(Some("G"), 1000, 1, 1000, 1)]);
}

#[test]
fn mok_compound_nouns_are_rejected_on_every_path() {
    let ctx = std_ctx();
    // 같은 호 가목적 — 목 인용으로 삼키지 않는다.
    let out = resolve_one(
        &one("「갑법」 제1조제1항제1호 가목을 적용한다. 같은 호 가목적에 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 1000, 1, 1000, 1)],
        "{:?}",
        triples(&out)
    );
    // 가목록·다목표 — 목록 사슬에 붙지 않는다.
    let out = resolve_one(
        &one("「갑법」 제1조제1항제1호 가목·나목 및 가목록을 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 1000, 1, 1000, 1), (Some("G"), 1000, 1, 1000, 2)],
        "{:?}",
        triples(&out)
    );
    let out = resolve_one(&one("「갑법」 제1조제1항제1호 가목·다목표에 따른다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 1000, 1, 1000, 1)],
        "{:?}",
        triples(&out)
    );
    // `제1호 가목적` — 공백이 목 앞에만 있어도 복합명사 가드를 우회하지 않는다.
    let out = resolve_one(&one("「갑법」 제1조제1항제1호 가목적에 따른다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 1000, 1, 1000, 0)],
        "{:?}",
        triples(&out)
    );
}

#[test]
fn mok_alone_path_accepts_spaced_and_double_spaced_same_ho_lists() {
    let ctx = std_ctx();
    let out = resolve_one(
        &one("「갑법」 제1조제1항제1호 가목을 적용한다. 같은 호 가 목 및 나 목에 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out),
        vec![
            (Some("G"), 1000, 1, 1000, 1),
            (Some("G"), 1000, 1, 1000, 1),
            (Some("G"), 1000, 1, 1000, 2),
        ],
        "{:?}",
        triples(&out)
    );
    let out = resolve_one(
        &one("「갑법」 제1조제1항제1호 가목·나 목 및 다 목에 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out),
        vec![
            (Some("G"), 1000, 1, 1000, 1),
            (Some("G"), 1000, 1, 1000, 2),
            (Some("G"), 1000, 1, 1000, 3),
        ],
        "{:?}",
        triples(&out)
    );
    let out = resolve_one(
        &one("「갑법」 제1조제1항제1호 가목을 적용한다. 같은  호 가목에 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out).len(),
        2,
        "같은  호(공백 두 개): {:?}",
        triples(&out)
    );
    assert_eq!(triples(&out)[1].4, 1);
}

#[test]
fn mok_letter_set_is_the_28_documented_letters() {
    let ctx = std_ctx();
    // 허목은 문서화된 28자 목 집합에 든다(수용), 각은 들지 않는다(거부).
    let out = resolve_one(&one("「갑법」 제1조제1항제1호 허목에 따른다."), &ctx);
    assert_eq!(triples(&out), vec![(Some("G"), 1000, 1, 1000, 28)]);
    let out = resolve_one(&one("「갑법」 제1조제1항제1호 각목에 따른다."), &ctx);
    assert_eq!(triples(&out), vec![(Some("G"), 1000, 1, 1000, 0)]);
}

// ---------------------------------------------------------------- 8. 괄호 병렬·제목 괄호

#[test]
fn parentheses_containing_other_article_citations_are_not_title_swallowed() {
    let ctx = std_ctx();
    let a = resolve_one(&one("「갑법」 제5조(제6조)에 따른다."), &ctx);
    let b = resolve_one(&one("「갑법」 제5조 (제6조)에 따른다."), &ctx);
    assert_eq!(
        triples(&a),
        triples(&b),
        "표기 간 결과가 갈린다: {:?} vs {:?}",
        triples(&a),
        triples(&b)
    );
    assert_eq!(
        triples(&a),
        vec![(Some("G"), 5000, 0, 0, 0), (Some("G"), 6000, 0, 0, 0)],
        "{:?}",
        triples(&a)
    );

    let out = resolve_one(
        &one("「갑법」 제5조(제9조에 따른 기준)제1항에 따른다."),
        &ctx,
    );
    assert!(
        out.refs
            .iter()
            .any(|r| r.dst.as_deref() == Some("G") && r.dst_art == 9000),
        "짧은 반각 제목 괄호 안 타 조 인용이 사라졌다: {:?}",
        triples(&out)
    );
}

#[test]
fn fullwidth_nested_and_trailing_unit_paren_lists_expand() {
    let ctx = std_ctx();
    // 전각 괄호
    let out = resolve_one(&one("「갑법」 제3조（제1항·제2항）에 따른다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![
            (Some("G"), 3000, 1, 0, 0),
            (Some("G"), 3000, 2, 0, 0),
            (Some("G"), 3000, 0, 0, 0),
        ],
        "{:?}",
        triples(&out)
    );
    // 중첩 목 병렬
    let out = resolve_one(&one("「갑법」 제5조(제1항(가목·나목))에 따른다."), &ctx);
    let t = triples(&out);
    assert!(
        t.contains(&(Some("G"), 5000, 1, 0, 1)) && t.contains(&(Some("G"), 5000, 1, 0, 2)),
        "중첩 목 병렬이 사라졌다: {t:?}"
    );
    // 괄호 뒤 항 표기
    let out = resolve_one(&one("「갑법」 제3조(제1항·제2항)제2항에 따른다."), &ctx);
    let t = triples(&out);
    assert_eq!(t.len(), 3, "{t:?}");
    assert!(
        t.contains(&(Some("G"), 3000, 1, 0, 0)) && t.contains(&(Some("G"), 3000, 2, 0, 0)),
        "{t:?}"
    );
}

// ---------------------------------------------------------------- 함께 확인

#[test]
fn nonstandard_parent_inference_reads_items_and_subs() {
    let ctx = ctx_of(&[("LC", "법률", "국가공무원법", &[46000])]);
    let l = law(
        "D_PAY",
        "공무원보수규정",
        vec![
            Art {
                code: p(1000),
                text: "제1조(목적) 이 영은 보수에 관한 사항을 규정한다.".into(),
                deleted: false,
                paras: vec![para_items(
                    1,
                    "",
                    vec![Item {
                        no: p(1000),
                        text: "1. 「국가공무원법」에 따른다.".into(),
                        deleted: false,
                        subs: vec![sub("가. 세부 기준")],
                    }],
                )],
                own_name: None,
                future: false,
            },
            art(
                2000,
                "제2조(보수) 법 제46조에 따라 보수를 지급한다.",
                vec![],
            ),
        ],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("LC"), 46000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );
}

#[test]
fn external_law_names_with_subordinate_suffix_still_resolve_by_full_name() {
    let ctx = std_ctx();
    // 상대 갈래에 `시행령`·`시행규칙` 을 더한 뒤에도 `건축법 시행령` 을 맨 `시행령` 으로 삼키지 않는다.
    for (text, id, art) in [
        ("건축법 시행령 제5조에 따른다.", "GA2", 5000),
        ("건축법 시행규칙 제5조에 따른다.", "GA3", 5000),
        ("건축법 제5조에 따른다.", "GA", 5000),
    ] {
        let out = resolve_one(&one(text), &ctx);
        assert_eq!(
            triples(&out),
            vec![(Some(id), art, 0, 0, 0)],
            "{text}: {:?}",
            triples(&out)
        );
    }
}

#[test]
fn dot_parallel_partial_or_general_noun_parts_are_not_blindly_parallel() {
    let ctx = std_ctx();
    // 일부만 문맥에 있어도 명시된 갑법 인용은 남긴다.
    let out = resolve_one(&one("갑법ㆍ미등록법 제5조에 따른다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 5000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );
    // 가운데 일반명사는 병렬 연쇄를 끊는다(양끝을 병렬로 잇지 않는다).
    let out = resolve_one(&one("갑법ㆍ일반명사ㆍ을법 제5조에 따른다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("E"), 5000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );
}

#[test]
fn spaced_branch_unit_guard_checks_word_boundary_and_units() {
    let ctx = std_ctx();
    // `원칙` 은 단위 `원` 이 아니다 → 의 2 는 가지번호다.
    let out = resolve_one(&one("「갑법」 제1조제1호 의 2 원칙에 따른다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 1000, 0, 1002, 0)],
        "{:?}",
        triples(&out)
    );
    // `2미터`·`300만원` 은 수량 단위다 → 가지번호가 아니다.
    let out = resolve_one(&one("「갑법」 제1조제1호 의 2미터에 따른다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 1000, 0, 1000, 0)],
        "{:?}",
        triples(&out)
    );
    let out = resolve_one(&one("「갑법」 제1조제1호 의 300만원에 따른다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 1000, 0, 1000, 0)],
        "{:?}",
        triples(&out)
    );
}

// ---------------------------------------------------------------- 실행 경계 (본체)

fn find_or_build_bin(pkg_and_bin: &str) -> PathBuf {
    let env_key = format!("CARGO_BIN_EXE_{pkg_and_bin}");
    if let Ok(p) = std::env::var(&env_key) {
        return PathBuf::from(p);
    }
    let exe = std::env::current_exe().expect("current exe");
    let mut dir = exe.parent().map(|p| p.to_path_buf());
    while let Some(d) = dir {
        let cand = d.join(pkg_and_bin);
        if cand.is_file() {
            return cand;
        }
        dir = d.parent().map(|p| p.to_path_buf());
    }
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let ws_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .unwrap_or(&manifest_dir);
    let mut cmd = Command::new(cargo);
    cmd.current_dir(ws_root)
        .args(["build", "--locked", "-p", pkg_and_bin, "--bin", pkg_and_bin]);
    let mut probe = std::env::current_exe().ok();
    while let Some(p) = probe {
        if p.file_name().and_then(|s| s.to_str()) == Some("debug") {
            if let Some(tdir) = p.parent() {
                cmd.arg("--target-dir").arg(tdir);
                break;
            }
        }
        probe = p.parent().map(|x| x.to_path_buf());
    }
    let st = cmd
        .status()
        .expect("cargo build fallback for binary target");
    assert!(st.success(), "cargo build --bin {pkg_and_bin} failed: {st}");
    let mut dir = std::env::current_exe()
        .expect("current exe")
        .parent()
        .map(|p| p.to_path_buf());
    while let Some(d) = dir {
        let cand = d.join(pkg_and_bin);
        if cand.is_file() {
            return cand;
        }
        dir = d.parent().map(|p| p.to_path_buf());
    }
    panic!("binary {pkg_and_bin} not found even after build fallback");
}

fn bin() -> PathBuf {
    find_or_build_bin("klaw-resolve")
}

struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Tmp {
        let p =
            std::env::temp_dir().join(format!("klaw_resolve_861_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
    fn path(&self, n: &str) -> PathBuf {
        self.0.join(n)
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(dir: &Path, args: &[&str], stdin: Option<&[u8]>) -> std::process::Output {
    let mut c = Command::new(bin());
    c.args(args)
        .current_dir(dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    let mut child = c.spawn().expect("klaw-resolve 실행");
    if let Some(data) = stdin {
        child.stdin.as_mut().unwrap().write_all(data).unwrap();
    }
    child.wait_with_output().unwrap()
}

const LAW_LINE: &str = r#"{"id":"A","name":"갑법","kind":"법률","context":false,"articles":[{"code":1000,"text":"제1조(목적) 이 법은 제2조에 따른다.","paras":[]}]}"#;

#[test]
fn rerun_without_annex_removes_stale_annex_file() {
    let t = Tmp::new("annex");
    let input = t.path("laws.jsonl");
    std::fs::write(&input, format!("{}\n", LAW_LINE)).unwrap();
    let inp = input.to_str().unwrap().to_string();

    let o = run(&t.0, &["--annex", "--out", "out", &inp], None);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(t.path("out/annex.jsonl").exists());
    assert!(t.path("out/refs.jsonl").exists());

    // 같은 출력 디렉터리에 --annex 없이 다시 실행: 옛 annex.jsonl 이 남지 않아야 한다.
    let o = run(&t.0, &["--out", "out", &inp], None);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(
        !t.path("out/annex.jsonl").exists(),
        "옛 annex.jsonl 이 남았다"
    );
    assert!(t.path("out/refs.jsonl").exists());
    let leftovers: Vec<String> = std::fs::read_dir(t.path("out"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp-") || n.contains(".bak-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "임시·백업 파일이 남았다: {leftovers:?}"
    );

    // 실패한 실행은 옛 annex.jsonl 을 건드리지 않는다.
    let o = run(&t.0, &["--annex", "--out", "out", &inp], None);
    assert!(o.status.success());
    let bad = t.path("bad.jsonl");
    std::fs::write(
        &bad,
        "{\"id\":\"Z\",\"name\":\"깨짐\",\"context\":false,\"articles\":[{\"code\":1000}]}\n",
    )
    .unwrap();
    let bad = bad.to_str().unwrap().to_string();
    let o = run(&t.0, &["--out", "out", &bad], None);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        t.path("out/annex.jsonl").exists(),
        "실패한 실행이 옛 annex.jsonl 을 지웠다"
    );
}

#[test]
fn probe_does_not_silently_skip_blank_lines() {
    let t = Tmp::new("probe");
    // 둘째 줄이 빈 줄: 조용히 건너뛰면 출력 줄 수가 입력과 어긋난다.
    let o = run(
        &t.0,
        &["probe"],
        Some("\"제5조\"\n\n\"제6조\"\n".as_bytes()),
    );
    assert_eq!(
        o.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("2번째 줄"), "{err}");
    assert!(err.contains("빈 줄"), "{err}");
    // 정상 입력은 줄 수만큼 출력한다.
    let o = run(&t.0, &["probe"], Some("\"제5조\"\n\"제6조\"\n".as_bytes()));
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(String::from_utf8_lossy(&o.stdout).lines().count(), 2);
}

// ---------------------------------------------------------------- 9. 판정 리뷰 후속 (#874)

#[test]
fn jung_between_law_name_and_citation_still_links_but_sentence_end_does_not() {
    let ctx = std_ctx();
    // 차단: `갑법 중 제5조`·약칭 `기준법 중 제5조`는 갑법으로 이어진다.
    let out = resolve_one(&one("갑법 중 제5조에 따른다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 5000, 0, 0, 0)],
        "갑법 중: {:?}",
        triples(&out)
    );
    let out = resolve_one(
        &one("「갑법」을 이하 \"기준법\"이라 한다. 기준법 중 제5조에 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 5000, 0, 0, 0)],
        "기준법 중: {:?}",
        triples(&out)
    );
    // 문장 끝 과잉 연결 차단은 유지한다.
    let out = resolve_one(&one("갑법. 제5조에 따른다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("T"), 5000, 0, 0, 0)],
        "갑법.: {:?}",
        triples(&out)
    );
}

#[test]
fn later_this_article_redefinition_overrides_earlier_alias_definition() {
    let ctx = std_ctx();
    // 비차단 1: 앞선 「갑법」 정의와 같은 별칭을 뒤에서 `이 조에서`로 다시 정의하면
    // 그 뒤 인용은 자기 법령(시험법)을 가리킨다.
    let l = law(
        "T",
        "시험법",
        vec![art(
            1000,
            "제1조(목적) 「갑법」(이하 \"기준법\"이라 한다) 기준법 제5조에 따른다. 이하 이 조에서 \"기준법\"이라 한다. 기준법 제6조에 따른다.",
            vec![],
        )],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 5000, 0, 0, 0), (Some("T"), 6000, 0, 0, 0)],
        "뒤 재정의가 무시됐다: {:?}",
        triples(&out)
    );
}

#[test]
fn possessive_owner_combines_with_subordinate_token_and_kinds_must_match() {
    let ctx = ctx_of(&[
        ("G", "법률", "갑법", &[5000]),
        ("GD", "대통령령", "갑법 시행령", &[5000]),
        ("GR", "부령", "갑법 시행규칙", &[5000]),
        ("GA", "법률", "건축법", &[5000]),
        ("GA2", "대통령령", "건축법 시행령", &[5000]),
        ("GA3", "부령", "건축법 시행규칙", &[5000]),
    ]);
    let build = |name: &str, text: &str| {
        law(
            "T",
            name,
            vec![art(1000, &format!("제1조(목적) {text}"), vec![])],
        )
    };
    // 비차단 2: 소유 법령이 앞에 있으면 결합한 이름이 먼저다(자기 모 시행령으로 가지 않는다).
    let out = resolve_one(
        &build("건축법 시행규칙", "「갑법」의 시행령 제5조에 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out),
        vec![(Some("GD"), 5000, 0, 0, 0)],
        "「갑법」의 시행령: {:?}",
        triples(&out)
    );
    let out = resolve_one(
        &build("건축법 시행규칙", "갑법의 시행령 제5조에 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out),
        vec![(Some("GD"), 5000, 0, 0, 0)],
        "갑법의 시행령: {:?}",
        triples(&out)
    );
    let out = resolve_one(&build("건축법", "갑법의 시행규칙 제5조에 따른다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("GR"), 5000, 0, 0, 0)],
        "갑법의 시행규칙: {:?}",
        triples(&out)
    );
    // 총리령은 부령(시행규칙)으로 갈아치우지 않고 이름만 남긴다.
    let out = resolve_one(&build("건축법", "총리령 제5조에 따른다."), &ctx);
    assert_eq!(out.refs.len(), 1, "총리령: {:?}", triples(&out));
    assert_eq!(out.refs[0].dst_name, "총리령");
    assert_eq!(out.refs[0].dst, None, "총리령이 부령으로 연결됐다");
    // 대통령령은 령으로 끝나는 아무 자기 문서가 아니라 시행령·대통령령일 때만 자기 자신이다.
    let out = resolve_one(&build("시험령", "대통령령 제5조에 따른다."), &ctx);
    assert_eq!(out.refs.len(), 1, "시험령의 대통령령: {:?}", triples(&out));
    assert_eq!(
        out.refs[0].dst, None,
        "시험령이 대통령령 자기 자신으로 연결됐다"
    );
    let out = resolve_one(&build("건축법 시행령", "대통령령 제5조에 따른다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("T"), 5000, 0, 0, 0)],
        "시행령의 대통령령: {:?}",
        triples(&out)
    );
}

#[test]
fn own_article_citation_at_body_start_is_not_stripped_as_heading() {
    let ctx = std_ctx();
    // 비차단 3: 제목 괄호 없이 자기 조 인용으로 시작하면 인용을 남긴다.
    let l = law(
        "T",
        "시험법",
        vec![art(3000, "제3조에 따라 신고하여야 한다.", vec![])],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("T"), 3000, 0, 0, 0)],
        "제3조에: {:?}",
        triples(&out)
    );
    // 머리말(공백·괄호 뒤)은 여전히 벗긴다.
    let l = law(
        "T",
        "시험법",
        vec![art(
            3000,
            "제3조(신고) 제5조에 따라 신고하여야 한다.",
            vec![],
        )],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("T"), 5000, 0, 0, 0)],
        "제3조(신고): {:?}",
        triples(&out)
    );
    let l = law(
        "T",
        "시험법",
        vec![art(3000, "제3조 신고는 제5조에 따른다.", vec![])],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("T"), 5000, 0, 0, 0)],
        "제3조 신고: {:?}",
        triples(&out)
    );
}

#[test]
fn parenthesized_item_list_under_para_and_deep_nesting_are_bounded() {
    let ctx = std_ctx();
    // 비차단 4: 항 아래 호 목록도 받는다.
    let out = resolve_one(&one("「갑법」 제3조(제1항(제1호·제2호))에 따른다."), &ctx);
    let t = triples(&out);
    assert!(
        t.contains(&(Some("G"), 3000, 1, 1000, 0)) && t.contains(&(Some("G"), 3000, 1, 2000, 0)),
        "항 아래 호 목록 소실: {t:?}"
    );
    // 깊은 중첩은 스택 오버플로 없이 거절된다(인용 자체는 남는다).
    let deep = format!(
        "「갑법」 제3조({}제1항{})에 따른다.",
        "제1항(".repeat(200),
        ")".repeat(200)
    );
    let out = resolve_one(&one(&deep), &ctx);
    assert!(
        out.refs.iter().any(|r| r.dst_art == 3000),
        "깊은 중첩: {:?}",
        triples(&out)
    );
}

#[test]
fn reversed_wave_range_makes_no_endpoint_and_start_branch_is_not_fabricated() {
    let ctx = std_ctx();
    // 비차단 5 뒤쪽: 역전 물결표 범위는 끝점을 만들지 않는다.
    assert_eq!(
        annex_vals(&one("별지 제3~1호서식에 따른다.")),
        vec![(2, 3000)]
    );
    assert_eq!(annex_vals(&one("서식 제3~1호에 따른다.")), vec![(2, 3000)]);
    // 비차단 5 앞쪽 반박 고정: 시작점 가지번호 뒤(제1호의4…)의 존재는 범위 표기만으로
    // 알 수 없으므로 만들지 않는다. 본번 중간값만 전개한다.
    let out = resolve_one(&one("「갑법」 제5조제1호의3부터 제3호까지에 따른다."), &ctx);
    let items: Vec<i64> = out.refs.iter().map(|r| r.dst_item).collect();
    assert_eq!(items, vec![1003, 2000, 3000], "{items:?}");
    assert_eq!(
        annex_vals(&one("별표 1의3부터 별표 3까지에 따른다.")),
        vec![(1, 1003), (1, 2000), (1, 3000)]
    );
}

#[test]
fn annex_branch_numbers_must_be_below_1000() {
    // 비차단 6: 별표·별지 가지번호 1000 이상은 다음 본번과 겹치므로 만들지 않는다.
    assert!(annex_vals(&one("별표 1의1000에 따른다.")).is_empty());
    assert!(annex_vals(&one("별표 1-1000에 따른다.")).is_empty());
    assert!(annex_vals(&one("서식 제1호의1000에 따른다.")).is_empty());
    assert!(annex_vals(&one("별지 제1호의1000서식에 따른다.")).is_empty());
    // 1000 미만은 유지한다.
    assert_eq!(annex_vals(&one("별표 1의999에 따른다.")), vec![(1, 1999)]);
}

#[test]
fn annex_self_reference_needs_a_name_boundary() {
    // 비차단 7: 자기 이름 `시험법`에 창 끝 `재시험법`이 오면 타법 가드를 건너뛰지 않는다.
    let build = |name: &str, text: &str| {
        law(
            "T",
            name,
            vec![art(1000, &format!("제1조(목적) {text}"), vec![])],
        )
    };
    assert!(
        annex_vals(&build("시험법", "재시험법 별표 1에 따른다.")).is_empty(),
        "재시험법 별표가 자기 별표로 통과했다"
    );
    assert_eq!(
        annex_vals(&build("시험법", "시험법 별표 1에 따른다.")),
        vec![(1, 1000)]
    );
}

#[test]
fn mok_and_unit_boundary_accept_copula_particles() {
    let ctx = std_ctx();
    // 비차단 8: 서술격 조사 연쇄 뒤 목도 받는다.
    for tail in [
        "가 목이다.",
        "가 목이며, 따른다.",
        "가 목이고, 따른다.",
        "가 목이라 한다.",
    ] {
        let out = resolve_one(&one(&format!("「갑법」 제1조제1항제1호 {tail}")), &ctx);
        assert_eq!(
            triples(&out),
            vec![(Some("G"), 1000, 1, 1000, 1)],
            "{tail}: {:?}",
            triples(&out)
        );
    }
    // 단위 경계도 같은 함수다: `의 3년이다`는 가지번호가 아니라 수량이다.
    let out = resolve_one(&one("「갑법」 제1조제1호 의 3년이다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 1000, 0, 1000, 0)],
        "3년이다: {:?}",
        triples(&out)
    );
}

// ---------------------------------------------------------------- 10. 추가 경계 회귀 (#861 독립 리뷰 보강)

#[test]
fn subordinate_suffix_after_multiword_or_external_law_is_not_hijacked() {
    let ctx = ctx_of(&[
        ("G", "법률", "갑법", &[1000, 3000, 5000]),
        ("G2", "대통령령", "갑법 시행령", &[1000, 3000, 5000]),
        (
            "FT1",
            "법률",
            "독점규제 및 공정거래에 관한 법률",
            &[1000, 5000],
        ),
        (
            "FT2",
            "대통령령",
            "독점규제 및 공정거래에 관한 법률 시행령",
            &[1000, 5000],
        ),
        ("SO1", "조례", "서울특별시 수도 조례", &[1000, 5000]),
        (
            "SO2",
            "규칙",
            "서울특별시 수도 조례 시행규칙",
            &[1000, 5000],
        ),
        ("GA", "법률", "건축법", &[1000, 3000, 5000]),
        ("GA2", "대통령령", "건축법 시행령", &[1000, 3000, 5000]),
        ("GA3", "부령", "건축법 시행규칙", &[1000, 3000, 5000]),
    ]);

    let citing = law(
        "GA3",
        "건축법 시행규칙",
        vec![art(
            1000,
            "제1조(목적) 독점규제 및 공정거래에 관한 법률 시행령 제5조 및 서울특별시 수도 조례 시행규칙 제5조에 따른다.",
            vec![],
        )],
    );
    let out = resolve_one(&citing, &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("FT2"), 5000, 0, 0, 0), (Some("SO2"), 5000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );

    let citing2 = law(
        "GA3",
        "건축법 시행규칙",
        vec![art(
            1000,
            "제1조(목적) 「갑법」 시행령 제5조에 따른다.",
            vec![],
        )],
    );
    let out2 = resolve_one(&citing2, &ctx);
    assert_eq!(
        triples(&out2),
        vec![(Some("G2"), 5000, 0, 0, 0)],
        "{:?}",
        triples(&out2)
    );

    let citing3 = law(
        "GA3",
        "건축법 시행규칙",
        vec![art(
            1000,
            "제1조(목적) 외부특별법률 시행령 제5조 및 타시군 수도 조례 시행규칙 제5조에 따른다.",
            vec![],
        )],
    );
    let out3 = resolve_one(&citing3, &ctx);
    assert!(
        out3.refs.is_empty(),
        "타법 하위법령이 자기 하위법령으로 연결됨: {:?}",
        triples(&out3)
    );

    // #874: 선행사 없는 `같은 법(제5조)`는 종류가 맞는 자기 문서로 잇고, 종류 불일치·미등록 타법만 버린다.
    let act = law(
        "GA",
        "건축법",
        vec![art(
            1000,
            "제1조(목적) 이 영(제5조) 또는 같은 법(제5조) 또는 미등록건축법 시행령(제5조)을 참고한다.",
            vec![],
        )],
    );
    let out4 = resolve_one(&act, &ctx);
    assert_eq!(
        triples(&out4),
        vec![(Some("GA"), 5000, 0, 0, 0)],
        "{:?}",
        triples(&out4)
    );
}

#[test]
fn same_unit_alias_redefinition_for_unquoted_single_quoted_and_item_scope() {
    let ctx = std_ctx();

    let out = resolve_one(
        &one("갑법(이하 \"기준법\"이라 한다) 기준법 제5조에 따르고, 을법(이하 \"기준법\"이라 한다) 기준법 제6조에 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 5000, 0, 0, 0), (Some("E"), 6000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );

    let out2 = resolve_one(
        &one("「갑법」을 (이하 '기준법'이라 한다) 기준법 제5조에 따르고, 「을법」을 (이하 '기준법'이라 한다) 기준법 제6조에 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out2),
        vec![(Some("G"), 5000, 0, 0, 0), (Some("E"), 6000, 0, 0, 0)],
        "{:?}",
        triples(&out2)
    );

    let l = law(
        "T",
        "시험법",
        vec![
            art(
                1000,
                "제1조(정의) 「갑법」(이하 \"기준법\"이라 한다)에 따른다.",
                vec![para_items(
                    1,
                    "① 다음 각 호에 따른다.",
                    vec![
                        item(
                            1000,
                            "1. 「을법」(이하 이 호에서 \"기준법\"이라 한다) 및 기준법 제5조",
                        ),
                        item(2000, "2. 기준법 제6조"),
                    ],
                )],
            ),
            art(
                2000,
                "제2조(적용) 갑법(이하 이 조에서 \"특례법\"이라 한다) 및 특례법 제3조에 따른다.",
                vec![],
            ),
        ],
    );
    let out3 = resolve_one(&l, &ctx);
    assert_eq!(
        triples(&out3),
        vec![
            (Some("E"), 5000, 0, 0, 0),
            (Some("G"), 6000, 0, 0, 0),
            (Some("G"), 3000, 0, 0, 0),
        ],
        "{:?}",
        triples(&out3)
    );
}

#[test]
fn annex_external_same_law_suffix_title_date_paren_and_form_range_variants() {
    let ext1 = one("「갑법」 제5조 및 같은 법 별표 1에 따른다.");
    assert_eq!(annex_vals(&ext1), Vec::<(i64, i64)>::new());

    let ext2 = one("「갑법」(법률 제20000호, 2024. 1. 1. 시행) 별표 1에 따른다.");
    assert_eq!(annex_vals(&ext2), Vec::<(i64, i64)>::new());

    let self1 = one("「시험법」 제5조 및 같은 법 별표 1에 따른다.");
    assert_eq!(annex_vals(&self1), vec![(1, 1000)]);
    let self2 = one("제5조 및 같은 법 별표 1에 따른다.");
    assert_eq!(annex_vals(&self2), vec![(1, 1000)]);

    let road_ext = law(
        "R",
        "도로법",
        vec![art(1000, "제1조(목적) 유료도로법 별표 1에 따른다.", vec![])],
    );
    assert_eq!(annex_vals(&road_ext), Vec::<(i64, i64)>::new());
    let road_self = law(
        "R",
        "도로법",
        vec![art(1000, "제1조(목적) 도로법의 별표 1에 따른다.", vec![])],
    );
    assert_eq!(annex_vals(&road_self), vec![(1, 1000)]);

    for txt in [
        "별지 제1호~제3호서식에 따른다.",
        "별지 제1~제3호서식에 따른다.",
        "서식 제1호~제3호에 따른다.",
    ] {
        let l = one(txt);
        assert_eq!(
            annex_vals(&l),
            vec![(2, 1000), (2, 2000), (2, 3000)],
            "{txt}"
        );
    }
}

#[test]
fn heading_inbody_self_cites_spaced_paren_lists_this_ho_mok_and_single_middledot_law() {
    let ctx = ctx_of(&[
        ("G", "법률", "갑법", &[1000, 3000, 5000]),
        ("E", "법률", "을법", &[1000, 3000, 5000]),
        ("B", "법률", "보육법", &[1000, 5000]),
        ("UB", "법률", "유아교육ㆍ보육법", &[1000, 5000]),
    ]);

    let l1 = law(
        "T",
        "시험법",
        vec![art(1000, "제1조제2항에 따른다.", vec![])],
    );
    assert_eq!(
        triples(&resolve_one(&l1, &ctx)),
        vec![(Some("T"), 1000, 2, 0, 0)]
    );

    let l2 = law(
        "T",
        "시험법",
        vec![art(1000, "제1조(제1항·제2항)에 따른다.", vec![])],
    );
    let out_l2 = resolve_one(&l2, &ctx);
    let t2 = triples(&out_l2);
    assert_eq!(
        t2,
        vec![(Some("T"), 1000, 1, 0, 0), (Some("T"), 1000, 2, 0, 0)],
        "{t2:?}"
    );

    let out_sp = resolve_one(&one("「갑법」 제3조 (제1항·제2항)에 따른다."), &ctx);
    let tsp = triples(&out_sp);
    assert_eq!(
        tsp,
        vec![
            (Some("G"), 3000, 1, 0, 0),
            (Some("G"), 3000, 2, 0, 0),
            (Some("G"), 3000, 0, 0, 0)
        ],
        "{tsp:?}"
    );
    let out_bad_sep = resolve_one(&one("「갑법」 제5조(가목과)에 따른다."), &ctx);
    assert_eq!(triples(&out_bad_sep), vec![(Some("G"), 5000, 0, 0, 0)]);

    let out_br1000 = resolve_one(&one("「갑법」(제5조의1000) 제3조에 따른다."), &ctx);
    assert_eq!(triples(&out_br1000), vec![(Some("G"), 3000, 0, 0, 0)]);

    let mut it2 = item(
        2000,
        "2. 「갑법」 제5조제1항제1호에도 불구하고 이 호 가목 및 공동호 나목에 따른다.",
    );
    it2.subs = vec![sub("가. 세부 기준")];
    let l_mok = law(
        "T",
        "시험법",
        vec![art(
            1000,
            "제1조(기준) 기준은 다음과 같다.",
            vec![
                para_items(
                    1,
                    "① 본문은 다음과 같다.",
                    vec![item(1000, "1. 첫째 호"), it2],
                ),
                para(2, "② 전항은 적용하지 아니한다."),
            ],
        )],
    );
    let out_mok = resolve_one(&l_mok, &ctx);
    let tmok = triples(&out_mok);
    assert_eq!(
        tmok,
        vec![
            (Some("G"), 5000, 1, 1000, 0),
            (Some("T"), 1000, 1, 2000, 1),
            (Some("T"), 1000, 1, 0, 0),
        ],
        "{tmok:?}"
    );

    let out_md = resolve_one(
        &one("유아교육ㆍ보육법 제5조 및 갑법ㆍ을법의 제5조에 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out_md),
        vec![
            (Some("UB"), 5000, 0, 0, 0),
            (Some("G"), 5000, 0, 0, 0),
            (Some("E"), 5000, 0, 0, 0),
        ],
        "{:?}",
        triples(&out_md)
    );
}

#[test]
fn review874_blocking_and_nonblocking_boundaries() {
    let ctx = std_ctx();
    let build = |name: &str, text: &str| {
        law(
            "T",
            name,
            vec![art(1000, &format!("제1조(목적) {}", text), vec![])],
        )
    };

    // 차단 1: 같은 법 별표 선행사 (앞 문장·약칭·최근접)
    assert!(annex_vals(&build("시험법", "을법에 따른다. 같은 법 별표 1에 따른다.")).is_empty());
    assert!(annex_vals(&build(
        "시험법",
        "「을법」에 따른다. 같은 법 별표 1에 따른다."
    ))
    .is_empty());
    assert!(annex_vals(&build("갑법", "「갑법」과 을법 같은 법 별표 1에 따른다.")).is_empty());
    assert_eq!(
        annex_vals(&build("을법", "「갑법」과 을법 같은 법 별표 1에 따른다.")),
        vec![(1, 1000)]
    );
    assert!(annex_vals(&one("기준 같은 법 별표 1에 따른다.")).is_empty());
    assert!(annex_vals(&one("같은 법 별표 1에 따른다.")).is_empty());
    assert_eq!(
        annex_vals(&one("이 법률 별표 1에 따른다.")),
        vec![(1, 1000)]
    );

    // 차단 2: 이 법률/같은 법률 시행령·괄호
    let act = law(
        "GA",
        "건축법",
        vec![art(
            1000,
            "제1조(목적) 이 법률 시행령 제5조에 따른다.",
            vec![],
        )],
    );
    assert_eq!(
        triples(&resolve_one(&act, &ctx)),
        vec![(Some("GA2"), 5000, 0, 0, 0)]
    );
    let ctx2 = ctx_of(&[
        ("G", "법률", "갑법", &[3000, 5000]),
        ("E", "법률", "을법", &[3000, 5000]),
        ("E2", "대통령령", "을법 시행령", &[5000]),
        ("GA", "법률", "건축법", &[5000, 6000]),
        ("GA2", "대통령령", "건축법 시행령", &[5000]),
    ]);
    let out = resolve_one(
        &one("「을법」 제3조 및 같은 법률 시행령 제5조에 따른다."),
        &ctx2,
    );
    assert_eq!(
        triples(&out),
        vec![(Some("E"), 3000, 0, 0, 0), (Some("E2"), 5000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );
    let act2 = law(
        "GA",
        "건축법",
        vec![art(
            1000,
            "제1조(목적) 이 법률(제5조) 및 같은 법률(제6조)에 따른다.",
            vec![],
        )],
    );
    assert_eq!(
        triples(&resolve_one(&act2, &ctx2)),
        vec![(Some("GA"), 5000, 0, 0, 0), (Some("GA"), 6000, 0, 0, 0)]
    );
    let dec = law(
        "GA2",
        "건축법 시행령",
        vec![art(1000, "제1조(목적) 이 법률 제5조에 따른다.", vec![])],
    );
    assert_eq!(
        triples(&resolve_one(&dec, &ctx2)),
        vec![(Some("GA"), 5000, 0, 0, 0)]
    );

    // 차단 3: 괄호 인용 접미사·다어절·짧은 이름
    for text in [
        "을규칙 (제5조)에 따른다.",
        "을지침 (제5조)에 따른다.",
        "을요령 (제5조)에 따른다.",
        "을세칙 (제5조)에 따른다.",
        "을규정 (제5조)에 따른다.",
        "민법 (제5조)에 따른다.",
        "독점규제 및 공정거래에 관한 법률 시행령 (제5조)에 따른다.",
        "서울특별시 수도 조례 (제5조)에 따른다.",
    ] {
        let out = resolve_one(&one(text), &ctx);
        assert!(out.refs.is_empty(), "{text}: {:?}", triples(&out));
    }
    assert_eq!(
        triples(&resolve_one(&one("시험법 (제5조)에 따른다."), &ctx)),
        vec![(Some("T"), 5000, 0, 0, 0)]
    );
    assert_eq!(
        triples(&resolve_one(&one("이 법률 (제5조)에 따른다."), &ctx)),
        vec![(Some("T"), 5000, 0, 0, 0)]
    );

    // 차단 4: 하위법령 앞 끼인 구
    let ctx3 = ctx_of(&[
        ("G", "법률", "갑법", &[5000]),
        ("GD", "대통령령", "갑법 시행령", &[5000]),
        ("GA", "법률", "건축법", &[5000]),
        ("GA2", "대통령령", "건축법 시행령", &[5000]),
        ("GA3", "부령", "건축법 시행규칙", &[5000]),
    ]);
    for text in [
        "「갑법」에 따른 시행령 제5조에 따른다.",
        "갑법에 따른 시행령 제5조에 따른다.",
        "갑법 중 시행령 제5조에 따른다.",
    ] {
        let l = law(
            "GA3",
            "건축법 시행규칙",
            vec![art(1000, &format!("제1조(목적) {}", text), vec![])],
        );
        assert_eq!(
            triples(&resolve_one(&l, &ctx3)),
            vec![(Some("GD"), 5000, 0, 0, 0)],
            "{text}"
        );
    }
    let l = law(
        "GA",
        "건축법",
        vec![art(
            1000,
            "제1조(목적) 이 법 중 시행령 제5조에 따른다.",
            vec![],
        )],
    );
    assert_eq!(
        triples(&resolve_one(&l, &ctx3)),
        vec![(Some("GA2"), 5000, 0, 0, 0)]
    );
    let l = law(
        "GA3",
        "건축법 시행규칙",
        vec![art(
            1000,
            "제1조(목적) 외부특별법률 중 시행령 제5조 및 타법률에 따른 시행규칙 제5조에 따른다.",
            vec![],
        )],
    );
    assert!(
        resolve_one(&l, &ctx3).refs.is_empty(),
        "{:?}",
        triples(&resolve_one(&l, &ctx3))
    );

    // 비차단 1: 억제 뒤 병렬·범위 끝점
    for text in [
        "외부특별법률 시행령 제5조 및 제6조에 따른다.",
        "미등록건축법 시행령(제5조) 및 제6조에 따른다.",
        "미등록건축법 시행령(제5조)부터 제7조까지에 따른다.",
    ] {
        let out = resolve_one(&one(text), &ctx);
        assert!(out.refs.is_empty(), "{text}: {:?}", triples(&out));
    }
    assert_eq!(
        triples(&resolve_one(
            &one("미등록건축법 시행령(제5조)를 참고하고 제6조에 따른다."),
            &ctx
        )),
        vec![(Some("T"), 6000, 0, 0, 0)]
    );

    // 비차단 2: 선행사 없는 같은 법 괄호·비괄호
    assert_eq!(
        triples(&resolve_one(&one("같은 법(제5조)에 따른다."), &ctx)),
        vec![(Some("T"), 5000, 0, 0, 0)]
    );
    assert_eq!(
        triples(&resolve_one(&one("같은 법 제5조에 따른다."), &ctx)),
        vec![(Some("T"), 5000, 0, 0, 0)]
    );
    let act3 = law(
        "GA",
        "건축법",
        vec![art(1000, "제1조(목적) 같은 영(제5조)에 따른다.", vec![])],
    );
    assert!(resolve_one(&act3, &ctx).refs.is_empty());

    // 비차단 4: 행정규칙 소유격
    let ctx4 = ctx_of(&[("D", "지침", "갑 운영지침", &[5000])]);
    assert_eq!(
        triples(&resolve_one(&one("갑 운영지침의 제5조에 따른다."), &ctx4)),
        vec![(Some("D"), 5000, 0, 0, 0)]
    );

    // 비차단 5: 복합 약칭 안쪽 정의
    let out = resolve_one(
        &one("「갑법」 및 「을법」(이하 \"기준법\"이라 한다)를 이하 \"양법\"이라 한다. 기준법 제5조와 양법 제6조에 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out),
        vec![
            (Some("E"), 5000, 0, 0, 0),
            (Some("G"), 6000, 0, 0, 0),
            (Some("E"), 6000, 0, 0, 0)
        ],
        "{:?}",
        triples(&out)
    );

    // 비차단 6: 제목 아닌 괄호 머리말
    let l5 = law(
        "T",
        "시험법",
        vec![art(5000, "제5조(제6조에 따른 사항) 정한다.", vec![])],
    );
    assert_eq!(
        triples(&resolve_one(&l5, &ctx)),
        vec![(Some("T"), 6000, 0, 0, 0)]
    );

    // 비차단 7: 별지·서식 범위 끝점 가지번호
    for txt in [
        "별지 제1호~제3호의2서식에 따른다.",
        "서식 제1호~제3호의2에 따른다.",
    ] {
        assert_eq!(
            annex_vals(&one(txt)),
            vec![(2, 1000), (2, 2000), (2, 3000), (2, 3002)],
            "{txt}"
        );
    }
    assert_eq!(
        annex_vals(&one("별지 제3호~제3호의2서식에 따른다.")),
        vec![(2, 3000), (2, 3002)]
    );

    // 비차단 8: 똑같은호 가목, 조 본문 이 항 가목
    let out = resolve_one(
        &one("「갑법」 제5조제1항제1호에도 불구하고 똑같은호 가목에 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 5000, 1, 1000, 0)],
        "{:?}",
        triples(&out)
    );
    assert!(resolve_one(&one("이 항 가목에 따른다."), &ctx)
        .refs
        .is_empty());
}

#[test]
fn review874_mok_scope_alias_does_not_leak_to_sibling_mok() {
    let ctx = std_ctx();
    let mut it = item(1000, "1. 다음 각 목에 따른다.");
    it.subs = vec![
        sub("가. 「을법」(이하 이 목에서 \"기준법\"이라 한다) 및 기준법 제5조"),
        sub("나. 기준법 제6조"),
    ];
    let l = law(
        "T",
        "시험법",
        vec![art(
            1000,
            "제1조(정의) 「갑법」(이하 \"기준법\"이라 한다)에 따른다.",
            vec![para_items(1, "① 다음 각 호에 따른다.", vec![it])],
        )],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("E"), 5000, 0, 0, 0), (Some("G"), 6000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );

    // 항 본문의 `이 호에서` 정의는 아래 호에 적용되지 않는다.
    let l2 = law(
        "T",
        "시험법",
        vec![art(
            1000,
            "제1조(정의) 「갑법」(이하 \"기준법\"이라 한다)에 따른다.",
            vec![para_items(
                1,
                "① 「을법」(이하 이 호에서 \"기준법\"이라 한다)에 따른다.",
                vec![item(1000, "1. 기준법 제5조")],
            )],
        )],
    );
    let out2 = resolve_one(&l2, &ctx);
    assert_eq!(
        triples(&out2),
        vec![(Some("G"), 5000, 0, 0, 0)],
        "{:?}",
        triples(&out2)
    );
}

#[test]
fn carbon874_blocking_boundaries() {
    let ctx = std_ctx();
    // 차단 1: 호 본문 인용 뒤 목의 상대 인용·범위 끝점이 호 그룹 안에서 이어진다.
    let mut it = item(1000, "1. 「갑법」 제3조제1항에 따른 사항");
    it.subs = vec![sub("가. 같은 조 제2항에 따른다.")];
    let l = law(
        "T",
        "시험법",
        vec![art(
            1000,
            "제1조(목적) 다음 각 호에 따른다.",
            vec![para_items(1, "① 다음 각 호에 따른다.", vec![it])],
        )],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 3000, 1, 0, 0), (Some("G"), 3000, 2, 0, 0)],
        "{:?}",
        triples(&out)
    );

    let mut it = item(1000, "1. 「갑법」 제3조부터");
    it.subs = vec![sub("가. 제6조까지의 사항")];
    let l = law(
        "T",
        "시험법",
        vec![art(
            1000,
            "제1조(목적) 다음 각 호에 따른다.",
            vec![para_items(1, "① 다음 각 호에 따른다.", vec![it])],
        )],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        triples(&out),
        vec![
            (Some("G"), 3000, 0, 0, 0),
            (Some("G"), 5000, 0, 0, 0),
            (Some("G"), 6000, 0, 0, 0)
        ],
        "{:?}",
        triples(&out)
    );

    // 간격이 사슬이 아니면 목 인용은 자기 법령으로 남고, 다른 호로는 이어지지 않는다.
    let mut it = item(1000, "1. 「갑법」 제3조에 따른 사항");
    it.subs = vec![sub("가. 제5조에 따른다.")];
    let l = law(
        "T",
        "시험법",
        vec![art(
            1000,
            "제1조(목적) 다음 각 호에 따른다.",
            vec![para_items(1, "① 다음 각 호에 따른다.", vec![it])],
        )],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 3000, 0, 0, 0), (Some("T"), 5000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );

    // 차단 2: 질의요지 전역 약칭이 첫 단위 맨 앞 인용에도 적용된다.
    let mut l = law(
        "T",
        "시험법",
        vec![art(
            1000,
            "제1조(회답) 기준법 제3조에 따른다.",
            vec![para(1, "① 기준법 제5조에도 따른다.")],
        )],
    );
    l.alias_text = "「갑법」(이하 \"기준법\"이라 한다) 제3조와 관련하여 문의한다.".into();
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        triples(&out),
        vec![(Some("G"), 3000, 0, 0, 0), (Some("G"), 5000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );

    // 차단 3: 법으로 끝나는 약칭·등록 법령 뒤 하위법령 인용이 합성 해소된다.
    let ctx3 = ctx_of(&[
        ("G", "법률", "갑법", &[1000, 3000, 5000]),
        ("G2", "대통령령", "갑법 시행령", &[1000, 3000, 5000]),
        ("G3", "부령", "갑법 시행규칙", &[1000, 3000, 5000]),
    ]);
    let out = resolve_one(
        &one("「갑법」(이하 \"기준법\"이라 한다) 기준법 시행령 제5조에 따른다."),
        &ctx3,
    );
    assert!(
        triples(&out).contains(&(Some("G2"), 5000, 0, 0, 0)),
        "{:?}",
        triples(&out)
    );
    let out = resolve_one(&one("기준법 시행령 제5조에 따른다."), &ctx3);
    assert_eq!(
        triples(&out),
        Vec::<(Option<&str>, i64, i64, i64, i64)>::new(),
        "미등록 약칭은 합성하지 않는다: {:?}",
        triples(&out)
    );
    let out = resolve_one(&one("갑법 시행규칙 제5조에 따른다."), &ctx3);
    assert_eq!(
        triples(&out),
        vec![(Some("G3"), 5000, 0, 0, 0)],
        "{:?}",
        triples(&out)
    );
    let out = resolve_one(&one("미등록법 시행령 제5조에 따른다."), &ctx3);
    assert_eq!(
        triples(&out),
        Vec::<(Option<&str>, i64, i64, i64, i64)>::new(),
        "{:?}",
        triples(&out)
    );

    // 차단 4: 괄호 병렬 뒤 목 꼬리가 호 병렬에 분배되고 복합 단위도 읽는다.
    // 바깥 호가 없을 때 주 레코드에 `item=0, mok=1` 유령 레코드를 남기지 않아야 한다(Lean Refs.lean `danglingMok` 방지).
    let out = resolve_one(&one("「갑법」 제3조제1항(제1호·제2호)가목에 따른다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![
            (Some("G"), 3000, 1, 1000, 1),
            (Some("G"), 3000, 1, 2000, 1),
            (Some("G"), 3000, 1, 0, 0),
        ],
        "{:?}",
        triples(&out)
    );
    let out = resolve_one(&one("「갑법」 제3조(제1항제1호·제2호)가목에 따른다."), &ctx);
    assert_eq!(
        triples(&out),
        vec![
            (Some("G"), 3000, 1, 1000, 1),
            (Some("G"), 3000, 1, 2000, 1),
            (Some("G"), 3000, 0, 0, 0),
        ],
        "{:?}",
        triples(&out)
    );
    // 대조군: 호 꼬리가 있으면 목은 주 레코드에만 남는다.
    let out = resolve_one(
        &one("「갑법」 제3조(제1항·제2항)제1항제2호가목에 따른다."),
        &ctx,
    );
    let t = triples(&out);
    assert!(t.contains(&(Some("G"), 3000, 1, 2000, 1)), "{t:?}");
    assert!(!t.contains(&(Some("G"), 3000, 2, 2000, 1)), "{t:?}");
}

#[test]
fn autorev874_mixed_currency_unit_possessive_cite_and_unit_carry_tails() {
    let ctx = std_ctx();
    // 1) 혼합 금액 단위(`3천5백만원`, `1억5천만원`, `1억 5,000만원`, `1만5000원`, `1억오천만원`)는 가지번호가 아니며,
    //    `사원`·`일원`·`조사원` 은 금액 단위로 오인하지 않고 가지번호를 유지한다.
    for amt in [
        "3천5백만원에",
        "1억5천만원은",
        "1억 5,000만원을",
        "1만5000원이다.",
        "1억오천만원에",
    ] {
        let out = resolve_one(&one(&format!("「갑법」 제1조제1호 의 {amt} 따른다.")), &ctx);
        assert_eq!(
            triples(&out),
            vec![(Some("G"), 1000, 0, 1000, 0)],
            "{amt}: {:?}",
            triples(&out)
        );
    }
    for non_amt in ["사원에", "일원은", "조사원을"] {
        let out = resolve_one(
            &one(&format!("「갑법」 제1조제1호 의 2 {non_amt} 따른다.")),
            &ctx,
        );
        assert_eq!(
            triples(&out),
            vec![(Some("G"), 1000, 0, 1002, 0)],
            "{non_amt}: {:?}",
            triples(&out)
        );
    }

    // 2) 낫표·상대 표지 뒤 소유격 `의`(`「갑법」의 제5조`, 시행령의 `이 법의 제5조`, `같은 법의 제5조`)와
    //    미등록 타법 뒤 `의`/`중`(`미등록법의 제5조`, `미등록법 중 제5조`) 경계.
    assert_eq!(
        triples(&resolve_one(&one("「갑법」의 제5조에 따른다."), &ctx)),
        vec![(Some("G"), 5000, 0, 0, 0)]
    );
    assert_eq!(
        triples(&resolve_one(
            &one("「갑법」(이하 \"기준법\"이라 한다)의 제5조에 따른다."),
            &ctx
        )),
        vec![(Some("G"), 5000, 0, 0, 0)]
    );
    let dec = law(
        "GA2",
        "건축법 시행령",
        vec![art(1000, "제1조(목적) 이 법의 제5조에 따른다.", vec![])],
    );
    assert_eq!(
        triples(&resolve_one(&dec, &ctx)),
        vec![(Some("GA"), 5000, 0, 0, 0)]
    );
    assert_eq!(
        triples(&resolve_one(
            &one("「갑법」 제3조 및 같은 법의 제5조에 따른다."),
            &ctx
        )),
        vec![(Some("G"), 3000, 0, 0, 0), (Some("G"), 5000, 0, 0, 0)]
    );
    assert!(resolve_one(&one("미등록법의 제5조에 따른다."), &ctx)
        .refs
        .is_empty());
    assert!(resolve_one(&one("미등록법 중 제5조에 따른다."), &ctx)
        .refs
        .is_empty());

    // 3) 호→목 UnitCarry 에서 중간 자기 항 인용(`제2항 및`)이 앞선 비사슬 타법 조 인용(`「갑법」 제3조에 따른 사항`)의
    //    간격을 덮어써 다음 목의 `제5조` 를 갑법으로 오연결하지 않아야 하며, 진짜 사슬(`제3조제1항 및` → `가. 제2항 및` → `나. 제5조`)은 이어진다.
    let mut it_nonchain = item(1000, "1. 「갑법」 제3조에 따른 사항");
    it_nonchain.subs = vec![sub("가. 제2항 및"), sub("나. 제5조에 따른다.")];
    let l_nc = law(
        "T",
        "시험법",
        vec![art(
            1000,
            "제1조(목적) 기준이다.",
            vec![
                para(2, "② 둘째 항이다."),
                para_items(1, "① 다음 각 호에 따른다.", vec![it_nonchain]),
            ],
        )],
    );
    assert_eq!(
        triples(&resolve_one(&l_nc, &ctx)),
        vec![
            (Some("G"), 3000, 0, 0, 0),
            (Some("T"), 1000, 2, 0, 0),
            (Some("T"), 5000, 0, 0, 0),
        ]
    );

    let mut it_chain = item(1000, "1. 「갑법」 제3조제1항 및");
    it_chain.subs = vec![sub("가. 제2항 및"), sub("나. 제5조에 따른다.")];
    let l_ch = law(
        "T",
        "시험법",
        vec![art(
            1000,
            "제1조(목적) 기준이다.",
            vec![para_items(1, "① 다음 각 호에 따른다.", vec![it_chain])],
        )],
    );
    assert_eq!(
        triples(&resolve_one(&l_ch, &ctx)),
        vec![
            (Some("G"), 3000, 1, 0, 0),
            (Some("G"), 3000, 2, 0, 0),
            (Some("G"), 5000, 0, 0, 0),
        ]
    );
}

#[test]
fn review874_form_branch_josa_antecedent_scoped_parent_junyong_and_relpi_chain() {
    let ctx = ctx_of(&[
        ("G", "법률", "갑법", &[1000, 3000, 5000, 6000]),
        ("GD", "대통령령", "갑법 시행령", &[5000]),
        ("E", "법률", "을법", &[1000, 3000, 5000, 6000]),
        ("LC", "법률", "국가공무원법", &[46000]),
        ("LL", "법률", "지방공무원법", &[46000]),
        ("GA", "법률", "건축법", &[5000]),
        ("GA2", "대통령령", "건축법 시행령", &[5000]),
        ("GA3", "부령", "건축법 시행규칙", &[5000]),
    ]);

    // 1) 서식 제1호의2(단건·범위)와 전각 숫자 1000 이상 가지번호 차단
    assert_eq!(annex_vals(&one("서식 제1호의2에 따른다.")), vec![(2, 1002)]);
    assert_eq!(annex_vals(&one("서식 제1의2호에 따른다.")), vec![(2, 1002)]);
    assert_eq!(
        annex_vals(&one("서식 제1호의2~제1호의4에 따른다.")),
        vec![(2, 1002), (2, 1003), (2, 1004)]
    );
    assert_eq!(
        annex_vals(&one("별지 제1호의2~제1호의4서식에 따른다.")),
        vec![(2, 1002), (2, 1003), (2, 1004)]
    );
    assert!(annex_vals(&one("서식 제1호의１０００에 따른다.")).is_empty());

    // 2) `같은 법 별표` 앞 조사 붙은 타법·자기법 선행사 및 자기 이름 뒤 괄호 주석
    assert!(annex_vals(&one("을법의 제5조 및 같은 법 별표 1에 따른다.")).is_empty());
    assert!(annex_vals(&one("제3조는 을법에 따른다. 같은 법 별표 1에 따른다.")).is_empty());
    assert_eq!(
        annex_vals(&one(
            "「갑법」 제3조에도 불구하고 시험법의 제5조 및 같은 법 별표 1에 따른다."
        )),
        vec![(1, 1000)]
    );
    assert_eq!(
        annex_vals(&one("이 법에 따른 기준 및 같은 법 별표 1에 따른다.")),
        vec![(1, 1000)]
    );
    assert_eq!(
        annex_vals(&one("「시험법」(이하 \"법\"이라 한다) 별표 1에 따른다.")),
        vec![(1, 1000)]
    );

    // 3) `이 법률에서` 약칭 수집·홑따옴표 무괄호 단일 정의 + 비정형 하위법령의 조 한정 약칭 전역 오염 방지
    let out_law_scope = resolve_one(
        &one("「갑법」(이하 이 법률에서 \"기준법\"이라 한다) 기준법 제5조와 「을법」을 이하 '특례법'이라 한다. 특례법 제6조에 따른다."),
        &ctx,
    );
    assert_eq!(
        triples(&out_law_scope),
        vec![(Some("G"), 5000, 0, 0, 0), (Some("E"), 6000, 0, 0, 0)]
    );
    let pay_reg =
        law(
            "D_PAY",
            "공무원보수규정",
            vec![
            art(1000, "제1조(목적) 이 영은 「국가공무원법」에서 위임된 보수를 규정한다.", vec![]),
            art(2000, "제2조(보수) 이 법 제46조에 따른다.", vec![]),
            art(
                3000,
                "제3조(특례) 「지방공무원법」(이하 이 조에서 \"법\"이라 한다) 법 제46조에 따른다.",
                vec![],
            ),
        ],
        );
    assert_eq!(
        triples(&resolve_one(&pay_reg, &ctx)),
        vec![(Some("LC"), 46000, 0, 0, 0), (Some("LL"), 46000, 0, 0, 0)]
    );

    // 4) 준용 사슬 꼬리의 공백 표기(`나 목`, `제 5조`), `같은 법률`, 전각·중첩 괄호 및 전각 `qparen_end`
    let jun1 = resolve_one(
        &one("「갑법」 제1조제1항제1호 가목 및 나 목을 준용한다."),
        &ctx,
    );
    assert_eq!(jun1.junyong, vec![0, 1]);
    let jun2 = resolve_one(&one("「갑법」 제3조 및 같은 법률 제 5조를 준용한다."), &ctx);
    assert_eq!(jun2.junyong, vec![0, 1]);
    let jun3 = resolve_one(
        &one("「갑법」 제3조 및 제5조（제1항·제2항）을 준용한다."),
        &ctx,
    );
    assert_eq!(jun3.junyong.len(), 4);
    let fw_qp = resolve_one(&one("「갑법」（제5조 및 제6조）에 따른다."), &ctx);
    assert_eq!(
        triples(&fw_qp),
        vec![(Some("G"), 5000, 0, 0, 0), (Some("G"), 6000, 0, 0, 0)]
    );
    assert!(fw_qp.refs[1]
        .extra
        .iter()
        .any(|e| matches!(e, Extra::Amb("paren_list"))));

    // 5) 하위 단위 범위 탈락 뒤 상대 인용 사슬 유지, 괄호 약칭 뒤 소유격 `의 시행령`, `전조`류 조사 연쇄 경계
    let rel1 = resolve_one(&one("「갑법」 제5조제101항 및 제2항에 따른다."), &ctx);
    assert_eq!(triples(&rel1), vec![(Some("G"), 5000, 2, 0, 0)]);
    let rel2 = resolve_one(
        &one("「갑법」 제5조제1항제1호의1000 및 제2호에 따른다."),
        &ctx,
    );
    assert_eq!(triples(&rel2), vec![(Some("G"), 5000, 1, 2000, 0)]);
    let rule = law(
        "GA3",
        "건축법 시행규칙",
        vec![art(
            1000,
            "제1조(목적) 「갑법」(이하 \"법\"이라 한다)의 시행령 제5조에 따른다.",
            vec![],
        )],
    );
    assert_eq!(
        triples(&resolve_one(&rule, &ctx)),
        vec![(Some("GD"), 5000, 0, 0, 0)]
    );
    let prev_guard = law(
        "T",
        "시험법",
        vec![
            art(1000, "제1조(목적) 목적이다.", vec![]),
            art(
                2000,
                "제2조(적용) 기준이다.",
                vec![para_items(
                    1,
                    "① 본문이다.",
                    vec![
                        item(1000, "1. 첫째 호"),
                        item(
                            2000,
                            "2. 전호나 전조부터 적용하되 전호이동과 전조의무는 제외한다.",
                        ),
                    ],
                )],
            ),
        ],
    );
    assert_eq!(
        triples(&resolve_one(&prev_guard, &ctx)),
        vec![(Some("T"), 2000, 1, 1000, 0), (Some("T"), 1000, 0, 0, 0)]
    );
}
