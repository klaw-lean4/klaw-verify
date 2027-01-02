//! #628 실제 법령 표기 변형에서 인용 소실·오연결 회귀 시험.
//!
//! 이슈에 적힌 입력마다 `refs`·`annex`·`junyong` 이 어떻게 나와야 하는지 고정한다.
//! 법령 dict 는 `klaw-xml parse` 가 내는 꼴에서 필요한 칸만 채운다.

use klaw_resolve::{
    annex_one, resolve_one, Art, ArtHead, Ctx, Extra, Item, Law, LawHead, PInt, Para, Ref, Sub,
};

fn p(v: i64) -> PInt {
    PInt::small(v)
}

/// 문맥 법령 목록. `(id, 이름, 조 코드)`
fn ctx_of(laws: &[(&str, &str, &[i64])]) -> Ctx {
    let mut c = Ctx::default();
    for (id, name, codes) in laws {
        c.add(&LawHead {
            id: id.to_string(),
            kind: "법률".to_string(),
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

/// 조 하나에 항들을 담은 시험 법령.
fn law(id: &str, name: &str, paras: &[&str]) -> Law {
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
        articles: vec![Art {
            code: p(1000),
            text: "제1조(목적) 이 법은 시험을 목적으로 한다.".to_string(),
            deleted: false,
            paras: paras
                .iter()
                .enumerate()
                .map(|(k, t)| Para {
                    no: p(k as i64 + 1),
                    text: t.to_string(),
                    deleted: false,
                    items: vec![],
                })
                .collect(),
            own_name: None,
            future: false,
        }],
        expired: Vec::new(),
    }
}

fn has(r: &Ref, e: &Extra) -> bool {
    r.extra
        .iter()
        .any(|x| std::mem::discriminant(x) == std::mem::discriminant(e))
}

/// `(dst, 조, 항, 호, 목)` 목록
fn targets(out: &klaw_resolve::LawOut) -> Vec<(Option<&str>, i64, i64, i64, i64)> {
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

fn std_ctx() -> Ctx {
    ctx_of(&[
        ("G", "갑법", &[1000, 3000, 5000, 6000, 7000, 9000]),
        ("E", "을법", &[1000, 3000, 5000, 7000, 9000]),
        ("B", "건축법", &[1000, 3000, 5000]),
        ("BR", "건축법 시행령", &[1000, 3000]),
        ("BS", "건축법 시행규칙", &[1000, 3000]),
    ])
}

#[test]
fn article_ranges_with_wave_and_dash_keep_middle_articles() {
    let ctx = std_ctx();
    for (label, sep) in [("~", "~"), ("∼", "∼"), ("–", "–"), ("-", "-"), ("—", "—")] {
        let l = law(
            "T",
            "시험법",
            &[&format!("「갑법」 제5조{sep}제7조에 따른다.")],
        );
        let out = resolve_one(&l, &ctx);
        let t = targets(&out);
        assert_eq!(t.len(), 3, "{label}: {t:?}");
        let arts: Vec<i64> = out.refs.iter().map(|r| r.dst_art).collect();
        assert!(
            arts.contains(&5000) && arts.contains(&7000),
            "{label}: {arts:?}"
        );
        let mid = out
            .refs
            .iter()
            .find(|r| r.dst_art == 6000)
            .unwrap_or_else(|| panic!("{label}: 가운데 조 없음"));
        assert!(
            has(mid, &Extra::Range),
            "{label}: 가운데 조에 range 표시가 없다"
        );
        assert!(
            out.refs.iter().all(|r| r.dst == Some("G".to_string())),
            "{label}: 대상 법령 오연결"
        );
    }
    // `부터 … 까지` 는 전에도 되던 길이다. 함께 고정한다.
    let l = law("T", "시험법", &["「갑법」 제5조부터 제7조까지에 따른다."]);
    let out = resolve_one(&l, &ctx);
    assert_eq!(out.refs.len(), 3);
    assert!(out
        .refs
        .iter()
        .any(|r| r.dst_art == 6000 && has(r, &Extra::Range)));
}

#[test]
fn mok_parallel_and_mok_range_and_same_ho() {
    let ctx = std_ctx();

    // 목 병렬: 가목·나목 및 다목
    let l = law(
        "T",
        "시험법",
        &["「갑법」 제1조제1항제1호 가목·나목 및 다목을 적용한다."],
    );
    let out = resolve_one(&l, &ctx);
    let moks: Vec<(i64, i64, i64)> = out
        .refs
        .iter()
        .map(|r| (r.dst_art, r.dst_item, r.dst_mok))
        .collect();
    assert_eq!(
        moks,
        vec![(1000, 1000, 1), (1000, 1000, 2), (1000, 1000, 3)],
        "목 병렬이 사라지거나 붕괴: {moks:?}"
    );
    assert_eq!(out.refs[0].dst_mok, 1);
    assert!(out.refs[1..].iter().all(|r| has(r, &Extra::Relative)));

    // 같은 호 가목: 앞 인용의 조·항·호를 물려받고 목만 바뀐다.
    let l = law(
        "T",
        "시험법",
        &["「갑법」 제1조제1항제1호 가목을 적용하고 같은 호 나목 및 다목도 적용한다."],
    );
    let out = resolve_one(&l, &ctx);
    let moks: Vec<(i64, i64, i64)> = out
        .refs
        .iter()
        .map(|r| (r.dst_art, r.dst_item, r.dst_mok))
        .collect();
    assert_eq!(
        moks,
        vec![(1000, 1000, 1), (1000, 1000, 2), (1000, 1000, 3)],
        "{moks:?}"
    );

    // 목 범위: 가목부터 다목까지 → 가·나·다, 가운데에 range
    let l = law(
        "T",
        "시험법",
        &["「갑법」 제1조제1항제1호 가목부터 다목까지 적용한다."],
    );
    let out = resolve_one(&l, &ctx);
    let moks: Vec<i64> = out.refs.iter().map(|r| r.dst_mok).collect();
    assert_eq!(moks, vec![1, 2, 3], "목 범위가 첫 목만 남음: {moks:?}");
    assert!(out.refs[1].extra.iter().any(|e| matches!(e, Extra::Range)));

    // 앞선 목이 없는 `제1항 및 나목` 은 목 사슬이 아니므로 나목을 인용으로 만들지 않는다.
    let l = law(
        "T",
        "시험법",
        &["「갑법」 제1조제1항 및 나목의 토지에 따른다."],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        targets(&out),
        vec![(Some("G"), 1000, 1, 0, 0)],
        "목 없는 앞 인용에 나목이 붙음: {:?}",
        targets(&out)
    );
}

#[test]
fn alias_definition_this_article_and_compound_alias_keep_later_uses() {
    let ctx = std_ctx();

    // `이하 이 조에서 "기준법"이라 한다` — 이 조가 속한 법령(갑법)을 가리킨다.
    let mut c = law(
        "T",
        "연계조문",
        &["이하 이 조에서 \"기준법\"이라 한다. 기준법 제5조에 따른다."],
    );
    c.own_name = Some("갑법".into());
    c.articles[0].own_name = Some("갑법".into());
    let out = resolve_one(&c, &ctx);
    assert_eq!(
        targets(&out),
        vec![(Some("G"), 5000, 0, 0, 0)],
        "이 조 약칭 정의 뒤 인용이 사라짐"
    );

    // `이하` 없이 `이 조에서는 "기준법"이라 한다` 만 쓴 경우에도 같은 약칭이 등록되어야 한다.
    let mut c2 = law(
        "T",
        "연계조문",
        &["이 조에서는 \"기준법\"이라 한다. 기준법 제5조에 따른다."],
    );
    c2.own_name = Some("갑법".into());
    c2.articles[0].own_name = Some("갑법".into());
    let out2 = resolve_one(&c2, &ctx);
    assert_eq!(
        targets(&out2),
        vec![(Some("G"), 5000, 0, 0, 0)],
        "`이 조에서는` 약칭 정의 뒤 인용이 사라짐"
    );

    // `「갑법」(이하 이 조에서 "기준법"이라 한다)` — 외부 법령 약칭이 자기 법령으로 덮이면 안 됨.
    let l_ext = law(
        "T",
        "시험법",
        &["「갑법」(이하 이 조에서 \"기준법\"이라 한다) 및 기준법 제5조에 따른다."],
    );
    let out_ext = resolve_one(&l_ext, &ctx);
    assert_eq!(
        targets(&out_ext),
        vec![(Some("G"), 5000, 0, 0, 0)],
        "외부 법령 '이하 이 조에서' 약칭이 자기 법령으로 덮임"
    );

    // 복합 약칭: `「갑법」 및 「을법」을 이하 "양 법"이라 한다` → 둘 다 낸다.
    let l = law(
        "T",
        "시험법",
        &["「갑법」 및 「을법」을 이하 \"양 법\"이라 한다. 양 법 제5조에 따른다."],
    );
    let out = resolve_one(&l, &ctx);
    let dsts: Vec<Option<&str>> = out.refs.iter().map(|r| r.dst.as_deref()).collect();
    assert_eq!(
        dsts,
        vec![Some("G"), Some("E")],
        "복합 약칭 인용이 사라짐: {dsts:?}"
    );
    assert!(out.refs.iter().all(|r| r.dst_art == 5000));

    // 복합 약칭의 주 대상은 먼저 적힌 법령(갑법)이므로 뒤에 이어지는 인용도 그 법령으로 이어야 한다.
    let l = law(
        "T",
        "시험법",
        &["「갑법」 및 「을법」을 이하 \"양 법\"이라 한다. 양 법 제5조 및 제6조에 따른다."],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        targets(&out),
        vec![
            (Some("G"), 5000, 0, 0, 0),
            (Some("E"), 5000, 0, 0, 0),
            (Some("G"), 6000, 0, 0, 0),
        ],
        "복합 약칭의 주 대상이 먼저 적힌 법령이 아님: {:?}",
        targets(&out)
    );
}

#[test]
fn alias_redefinition_does_not_rewrite_earlier_uses() {
    let ctx = std_ctx();
    let l = law(
        "T",
        "시험법",
        &[
            "「갑법」(이하 \"기준법\"이라 한다) 제5조에 따른다.",
            "기준법 제3조를 본다.",
            "「을법」(이하 \"기준법\"이라 한다) 제7조에 따른다.",
            "기준법 제9조를 본다.",
        ],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        targets(&out),
        vec![
            (Some("G"), 5000, 0, 0, 0),
            (Some("G"), 3000, 0, 0, 0),
            (Some("E"), 7000, 0, 0, 0),
            (Some("E"), 9000, 0, 0, 0),
        ],
        "약칭 재정의가 앞선 사용까지 덮어씀"
    );
}

#[test]
fn annex_numbers_accept_title_variants() {
    let l = law(
        "T",
        "시험법",
        &["별표 1-1, 별표 제1호, 별지 1호서식, 별지 제1-1호서식, 서식 제1호를 본다."],
    );
    let an = annex_one(&l).unwrap();
    let got: Vec<(i64, String)> = an
        .iter()
        .map(|a| (a.kind, format!("{:?}", a.annex)))
        .collect();
    // 별표 1-1(1001)·별표 제1호(1000) 다음에 별지 1호서식(1000)·별지 제1-1호서식(1001)·서식 제1호(1000)
    assert_eq!(
        got,
        vec![
            (1, "Small(1001)".to_string()),
            (1, "Small(1000)".to_string()),
            (2, "Small(1000)".to_string()),
            (2, "Small(1001)".to_string()),
            (2, "Small(1000)".to_string()),
        ],
        "별표·별지·서식 표기 변형이 본문 인용으로 잡히지 않음"
    );
}

#[test]
fn parenthetical_parallel_paragraphs_and_items_are_kept() {
    let ctx = std_ctx();
    let l = law(
        "T",
        "시험법",
        &["「갑법」 제3조(제1항·제2항) 및 제4조(제1호·제2호)에 따른다."],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        targets(&out),
        vec![
            (Some("G"), 3000, 1, 0, 0),
            (Some("G"), 3000, 2, 0, 0),
            (Some("G"), 3000, 0, 0, 0),
            (Some("G"), 4000, 0, 1000, 0),
            (Some("G"), 4000, 0, 2000, 0),
            (Some("G"), 4000, 0, 0, 0),
        ],
        "괄호 병렬 항·호가 사라지거나 출처 조로 오연결됨"
    );

    // 이중 괄호: 제5조(제1항(가목))
    let l = law("T", "시험법", &["「갑법」 제5조(제1항(가목))에 따른다."]);
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        targets(&out),
        vec![(Some("G"), 5000, 1, 0, 1), (Some("G"), 5000, 0, 0, 0)],
        "{:?}",
        targets(&out)
    );

    // 괄호 안의 `각목`·`(각)` 처럼 가나다 목 글자가 아닌 낱말은 목 토큰으로 세지 않는다(패닉 금지).
    for text in [
        "「갑법」 제5조(제1항 각목)에 따른다.",
        "「갑법」 제5조(제1항(각))에 따른다.",
    ] {
        let l = law("T", "시험법", &[text]);
        let out = resolve_one(&l, &ctx);
        assert_eq!(
            targets(&out),
            vec![(Some("G"), 5000, 0, 0, 0)],
            "{text}: {:?}",
            targets(&out)
        );
    }
}

#[test]
fn previous_and_this_article_relative_references_make_refs() {
    let ctx = std_ctx();
    let mut l = law("T", "시험법", &["전항 및 전조, 전호, 본조에 따른다."]);
    l.articles[0].code = p(2000);
    l.articles[0].paras = vec![
        Para {
            no: p(1),
            text: "제1항 본문이다.".into(),
            deleted: false,
            items: vec![],
        },
        Para {
            no: p(2),
            text: "제2항 본문이다.".into(),
            deleted: false,
            items: vec![
                Item {
                    no: p(1000),
                    text: "제1호다. 전호에 따른다.".into(),
                    deleted: false,
                    subs: vec![],
                },
                Item {
                    no: p(2000),
                    text: "전항 및 전조, 전호, 본조에 따른다.".into(),
                    deleted: false,
                    subs: vec![Sub {
                        text: "가목이다.".into(),
                        deleted: false,
                    }],
                },
            ],
        },
    ];
    let out = resolve_one(&l, &ctx);
    let rel: Vec<(i64, i64, i64)> = out
        .refs
        .iter()
        .filter(|r| has(r, &Extra::Relative))
        .map(|r| (r.dst_art, r.dst_para, r.dst_item))
        .collect();
    assert!(rel.contains(&(2000, 1, 0)), "전항: {rel:?}");
    assert!(rel.contains(&(1000, 0, 0)), "전조: {rel:?}");
    assert!(rel.contains(&(2000, 2, 1000)), "전호: {rel:?}");
    assert!(
        !rel.iter().any(|&(_, _, i)| i > 1000),
        "제1호의 전호·1000배수 오계산 금지: {rel:?}"
    );
    assert!(rel.contains(&(2000, 0, 0)), "본조: {rel:?}");

    // 가지번호 조문(`제2조의2`)의 `전조` 는 앞 번지수(제1조의2)가 아니라 같은 번지수의 본조(제2조)다.
    let mut b = law("T", "시험법", &["전조에 따른다."]);
    b.articles[0].code = p(2002);
    let bout = resolve_one(&b, &ctx);
    let brel: Vec<(i64, i64, i64)> = bout
        .refs
        .iter()
        .filter(|r| has(r, &Extra::Relative))
        .map(|r| (r.dst_art, r.dst_para, r.dst_item))
        .collect();
    assert!(
        brel.contains(&(2000, 0, 0)),
        "가지번호 조문의 전조: {brel:?}"
    );
    assert!(
        !brel.iter().any(|&(a, _, _)| a == 1002),
        "전조가 제1조의2로 계산됨: {brel:?}"
    );
}

#[test]
fn joined_law_names_keep_every_law() {
    let ctx = std_ctx();
    let l = law("T", "시험법", &["「갑법」 및 「을법」 제5조에 따른다."]);
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        targets(&out),
        vec![(Some("G"), 5000, 0, 0, 0), (Some("E"), 5000, 0, 0, 0)],
        "「A」 및 「B」 제5조"
    );

    let l = law("T", "시험법", &["갑법ㆍ을법 제5조에 따른다."]);
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        targets(&out),
        vec![(Some("G"), 5000, 0, 0, 0), (Some("E"), 5000, 0, 0, 0)],
        "갑법ㆍ을법 제5조"
    );
}

#[test]
fn spaced_branch_and_quoted_law_name_are_resolved() {
    let ctx = std_ctx();
    let l = law(
        "T",
        "시험법",
        &["「갑법」 제 5조 및 제5조의 2, 제5조제2항에 따른다."],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        targets(&out),
        vec![
            (Some("G"), 5000, 0, 0, 0),
            (Some("G"), 5002, 0, 0, 0),
            (Some("G"), 5000, 2, 0, 0),
        ],
        "공백 가지번호·`제 5조` 가 사라짐: {:?}",
        targets(&out)
    );

    // 큰따옴표로 감싼 법령명
    let l = law("T", "시험법", &["“갑법” 제5조에 따른다."]);
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        targets(&out),
        vec![(Some("G"), 5000, 0, 0, 0)],
        "이중따옴표 법령명 인용이 사라짐"
    );
}

#[test]
fn enforcement_rule_this_law_this_decree_and_rule_point_to_parents() {
    let ctx = std_ctx();
    let l = law(
        "T",
        "건축법 시행규칙",
        &["이 법 제5조 및 이 영 제3조에 따른다."],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        targets(&out),
        vec![(Some("B"), 5000, 0, 0, 0), (Some("BR"), 3000, 0, 0, 0)],
        "시행규칙의 `이 법`·`이 영` 이 출처 시행규칙으로 오연결됨"
    );

    let l = law(
        "T",
        "건축법 시행규칙",
        &["같은 법 제5조 및 규칙 제3조에 따른다."],
    );
    let out = resolve_one(&l, &ctx);
    assert_eq!(
        targets(&out),
        vec![(Some("B"), 5000, 0, 0, 0), (Some("T"), 3000, 0, 0, 0)],
        "시행규칙의 `같은 법`·`규칙` 이 ref 0건"
    );
}

#[test]
fn junyong_edge_survives_each_ho_outside_part() {
    let ctx = std_ctx();
    let l = law("T", "시험법", &["제5조제1항 각 호 외의 부분을 준용한다."]);
    let out = resolve_one(&l, &ctx);
    assert_eq!(out.refs.len(), 1);
    assert_eq!(out.junyong, vec![0], "준용 간선이 생기지 않음");
    assert!(out.refs[0]
        .extra
        .iter()
        .any(|e| matches!(e, Extra::Subs(_))));
}
