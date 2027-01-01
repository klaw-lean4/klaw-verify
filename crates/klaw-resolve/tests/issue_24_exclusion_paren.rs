//! #24 제외 괄호 안 인용 전개 금지 회귀 시험.
//!
//! `(제3호를 제외한다)` 류 괄호 안 인용은 제외 대상의 지시일 뿐 실체
//! 인용이 아니므로 `refs` 로 전개하지 않는다. 괄호 밖 제외 서술, 제외
//! 서술 뒤의 인용, 중첩 괄호 안 제외 서술은 실체 인용으로 남는다
//! (INV-10 양·음성 대조). 법령 dict 는 합성 픽스처다.

use klaw_resolve::{resolve_one, Art, ArtHead, Ctx, Law, LawHead, PInt, Para};

fn p(v: i64) -> PInt {
    PInt::small(v)
}

fn ctx() -> Ctx {
    let mut c = Ctx::default();
    for (id, name, codes) in [
        ("G", "갑법", &[1000, 3000, 5000, 6000, 7000][..]),
        ("T", "시험법", &[1000, 5000][..]),
    ] {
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

fn law(text: &str) -> Law {
    Law {
        id: "T".to_string(),
        name: "시험법".to_string(),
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
            paras: vec![Para {
                no: p(1),
                text: text.to_string(),
                deleted: false,
                items: vec![],
            }],
            own_name: None,
            future: false,
        }],
        expired: Vec::new(),
    }
}

/// `(dst, 조, 항, 호, 목)` 목록
fn targets(text: &str) -> Vec<(Option<String>, i64, i64, i64, i64)> {
    let out = resolve_one(&law(text), &ctx());
    out.refs
        .iter()
        .map(|r| (r.dst.clone(), r.dst_art, r.dst_para, r.dst_item, r.dst_mok))
        .collect()
}

fn has(text: &str, art: i64, para: i64, item: i64, mok: i64) -> bool {
    targets(text)
        .iter()
        .any(|(_, a, pa, i, m)| (*a, *pa, *i, *m) == (art, para, item, mok))
}

#[test]
fn exclusion_paren_citations_are_not_expanded() {
    // 양성: 각 호 뒤 제외 괄호의 호는 전개되지 않고, 앞 실체 인용은 남는다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 제외한다)의 사업에 따른다.";
    assert!(has(t, 5000, 1, 0, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 3000, 0), "{:?}", targets(t));

    // 양성: 병렬 제외(`제3호 및 제4호는 제외한다`)는 둘 다 전개되지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호 및 제4호는 제외한다)의 사업에 따른다.";
    assert!(!has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 양성: 제외 대상을 수식하는 형태(`제3호에 해당되는 사업자는 제외한다`).
    let t = "「갑법」 제5조제1항 각 호에 따른 사업자(제3호에 해당되는 사업자는 제외한다)에 따른다.";
    assert!(!has(t, 5000, 1, 3000, 0), "{:?}", targets(t));

    // 양성: 괄호 안 범위 제외는 끝점·중간 단위 모두 전개되지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제1호부터 제3호까지를 제외한다)의 사업에 따른다.";
    assert!(!has(t, 5000, 1, 1000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 2000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 3000, 0), "{:?}", targets(t));

    // 양성: 괄호 안 조 인용 제외.
    let t = "이 법(「갑법」 제5조와 제6조는 제외한다)을 적용한다.";
    assert!(!has(t, 5000, 0, 0, 0), "{:?}", targets(t));
    assert!(!has(t, 6000, 0, 0, 0), "{:?}", targets(t));

    // 양성: 제외 괄호 안 목 인용.
    let t = "「갑법」 제5조제1항제1호 각 목(나목을 제외한다)에 따른다.";
    assert!(has(t, 5000, 1, 1000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 1000, 2), "{:?}", targets(t));
}

#[test]
fn substantive_citations_around_exclusion_stay() {
    // 음성: 괄호 밖 제외 서술의 인용은 종전대로 전개된다.
    let t = "「갑법」 제5조제1항제3호를 제외한 각 호의 사업에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));

    // 음성: 제외 서술 뒤 인용은 실체 인용이다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 제외하고 제4호를 적용한다)에 따른다.";
    assert!(!has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성: 적용 서술이 먼저 오는 인용은 뒤 제외 서술에 접히지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 적용하고 제4호는 제외한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성: 제외 없는 괄호 안 인용은 그대로 전개된다.
    let t = "「갑법」 제5조제1항 각 호(제3호의 규정에 따른다)의 사업에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));

    // 음성: 중첩 괄호 안 제외 서술은 바깥 인용을 제외로 만들지 않는다.
    let t = "「갑법」 제5조제1항제3호(종전 규정은 제외한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));

    // 음성: 제외 괄호 뒤 병렬 인용은 같은 법령으로 이어진다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 제외한다) 및 제6조에 따른다.";
    assert!(has(t, 6000, 0, 0, 0), "{:?}", targets(t));
    assert!(
        targets(t).iter().all(|(d, ..)| d.as_deref() == Some("G")),
        "{:?}",
        targets(t)
    );
}

#[test]
fn exclusion_negation_and_inclusion_keep_refs() {
    // 음성(blk1): 제외를 부정하면 실체 인용으로 남는다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 제외하지 아니한다)의 사업에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));

    let t = "「갑법」 제5조제1항 각 호(제3호는 제외 대상이 아니다)의 사업에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));

    // 음성(blk1): 포함 서술이 먼저 오면 뒤 제외 서술에 접히지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 포함하고 제4호는 제외한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성(blk1): 조 인용에서도 부정·포함 가드가 같다.
    let t = "이 법(「갑법」 제5조를 제외하지 아니한다)을 적용한다.";
    assert!(has(t, 5000, 0, 0, 0), "{:?}", targets(t));

    let t = "이 법(「갑법」 제5조는 제외 대상이 아니다)을 적용한다.";
    assert!(has(t, 5000, 0, 0, 0), "{:?}", targets(t));

    let t = "이 법(「갑법」 제5조를 포함하고 제6조는 제외한다)을 적용한다.";
    assert!(has(t, 5000, 0, 0, 0), "{:?}", targets(t));
    assert!(!has(t, 6000, 0, 0, 0), "{:?}", targets(t));

    // 양성 대조: 앞 제외 부정이 뒤 실제 제외까지 가리지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 제외하지 아니하고 제4호는 제외한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 양성 대조: 부정·포함 없는 제외는 종전대로 전개되지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 제외한다)의 사업에 따른다.";
    assert!(!has(t, 5000, 1, 3000, 0), "{:?}", targets(t));

    // 양성(blk1): 제외 대상을 수식하는 포함형(`포함하는`·`포함하여`)은
    // 포함 선행 가드가 아니라 제외 대상의 일부이므로 전개하지 않는다.
    let t = "「갑법」 제5조제1항 각 호에 따른 사업자(제3호를 포함하는 사업자는 제외한다)에 따른다.";
    assert!(!has(t, 5000, 1, 3000, 0), "{:?}", targets(t));

    let t = "「갑법」 제5조제1항 각 호에 따른 사업자(제3호를 포함하여 제4호에 해당하는 사업자는 제외한다)에 따른다.";
    assert!(!has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성 대조(blk1): 포함 연결형 `포함하여`가 아니라 `포함하고`·`포함하며`
    // 뒤 제외 서술이면 앞 인용을 접지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 포함하며 제4호는 제외한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성(blk1): 사업자 수식형 괄호에서도 부정·포함이면 앞 항으로 이어진다.
    let t = "「갑법」 제5조제1항 각 호에 따른 사업자(제3호를 제외하지 아니한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));

    let t = "「갑법」 제5조제1항 각 호에 따른 사업자(제3호는 제외 대상이 아니다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));

    let t = "「갑법」 제5조제1항 각 호에 따른 사업자(제3호를 포함하고 제4호는 제외한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 양성 대조: 사업자 수식형의 실제 제외는 여전히 전개되지 않는다.
    let t = "「갑법」 제5조제1항 각 호에 따른 사업자(제3호에 해당되는 사업자는 제외한다)에 따른다.";
    assert!(!has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
}

#[test]
fn exclusion_anchor_chain_clause_boundary() {
    // 양성(blk2): 제외 괄호 뒤 절 경계를 넘은 `다음 각 호 중 제4호` 는
    // 앞 법령·항으로 귀속되지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 제외한다)의 사업자는 다음 각 호 중 제4호에 따른다.";
    assert!(has(t, 5000, 1, 0, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));
    assert!(
        targets(t)
            .iter()
            .all(|(d, _, _, i, _)| !(d.as_deref() == Some("G") && *i == 4000)),
        "{:?}",
        targets(t)
    );

    let t = "「갑법」 제5조제1항 각 호(제3호를 제외한다)에 해당하는 사업자는 다음 각 호 중 제4호에 따른다.";
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성 대조(의도 케이스): 괄호 안 `제외하고` 뒤 실체 인용은 이어진다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 제외하고 제4호를 적용한다)에 따른다.";
    assert!(!has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성 대조(의도 케이스): 제외 괄호 뒤 `및` 병렬 인용은 이어진다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 제외한다) 및 제4호에 따른다.";
    assert!(!has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성 대조: 제외 대상 수식구가 길어도 `제외한다) 및` 이면 이어진다.
    let t = "「갑법」 제5조제1항 각 호에 따른 사업자(제3호에 해당되는 사업자는 제외한다) 및 제4호에 따른다.";
    assert!(!has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // validNB6: 문장 경계를 넘으면 제외 앵커 사슬로 잇지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 제외한다). 제4호에 따른다.";
    assert!(has(t, 5000, 1, 0, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성 대조(blk2): 제외 부정 앵커 뒤 사슬은 이어진다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 제외하지 아니하고 제4호를 적용한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    let t = "「갑법」 제5조제1항 각 호(제3호를 제외하지 아니하며 제4호를 적용한다)에 따른다.";
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성 대조(blk2): 제외 부정 앵커 뒤 병렬 인용도 이어진다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 제외하지 아니한다) 및 제4호에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성 대조(blk2): 포함 앵커 뒤 사슬도 이어진다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 포함하고 제4호를 적용한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    let t = "「갑법」 제5조제1항 각 호(제3호를 포함하며 제4호를 적용한다)에 따른다.";
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 양성(blk2 절 경계 유지): 부정 앵커여도 절 경계를 넘은 `다음 각 호 중
    // 제4호` 는 앞 법령·항으로 잇지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 제외하지 아니한다)의 사업자는 다음 각 호 중 제4호에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));
    assert!(
        targets(t)
            .iter()
            .all(|(d, _, _, i, _)| !(d.as_deref() == Some("G") && *i == 4000)),
        "{:?}",
        targets(t)
    );

    // 양성(blk2 문장 경계 유지): 부정 앵커여도 문장을 넘지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 제외하지 아니한다). 제4호에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));
}

#[test]
fn exclusion_window_400_boundary() {
    // #220 validNB: 제외 괄호 탐색 창(`in_exclusion_paren` WIN=400) 양쪽
    // 경계를 고정한다. 인용 끝에서 `제외` 시작까지 392자(창 안)면 수식구가
    // 길어도 접힌 인용으로 남고(전개 안 함), 406자(창 밖)면 괄호를 찾지
    // 못해 실체 인용으로 전개된다(INV-05: 창 밖은 확장 쪽 fail-open).
    // 합성 수식구 14자 × 28 = 392자, × 29 = 406자.
    let filler28 = "가나다라마바사아자차카타파하".repeat(28);
    let filler29 = "가나다라마바사아자차카타파하".repeat(29);

    // 창 안(392자): 제3호는 제외 괄호 안이라 전개되지 않는다.
    let t = format!("「갑법」 제5조제1항 각 호(제3호{filler28}제외한다)에 따른다.");
    assert!(has(&t, 5000, 1, 0, 0), "{:?}", targets(&t));
    assert!(!has(&t, 5000, 1, 3000, 0), "{:?}", targets(&t));

    // 창 밖(406자): 괄호를 400자 안에서 닫지 못해 실체 인용으로 전개된다.
    let t = format!("「갑법」 제5조제1항 각 호(제3호{filler29}제외한다)에 따른다.");
    assert!(has(&t, 5000, 1, 0, 0), "{:?}", targets(&t));
    assert!(has(&t, 5000, 1, 3000, 0), "{:?}", targets(&t));
}

#[test]
fn exclusion_anchor_chain_sentence_stop_hanja() {
    // #220 validNB: 한글 문장 경계 `。` 도 `.` 과 똑같이 제외·포함 앵커
    // 사슬을 끊는다(문장을 넘어 앞 인용의 대상·항을 상속하지 않는다).
    // 양성: 제외 괄호 뒤 `。` 다음 인용은 앞 항으로 이어지지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 제외한다)。 제4호에 따른다.";
    assert!(has(t, 5000, 1, 0, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 양성: 제외 부정 앵커는 실체로 남되 `。` 를 넘은 뒤 인용은 잇지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 제외하지 아니한다)。 제4호에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 양성: 포함 앵커 뒤 사슬(제4호)은 괄호 안에서 이어지지만, `。` 를 넘은
    // 제5호는 잇지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호를 포함하고 제4호를 적용한다)。 제5호에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 5000, 0), "{:?}", targets(t));
}

#[test]
fn neg_incl_anchor_auxiliary_particle_and_subject_modifier() {
    // #220 validNB: 제외 부정·포함 앵커 앞의 보조사 `도`·`만`과 짧은 주어
    // 수식 `의 규정`+조사도 조사 자리로 보아 뒤 인용의 사슬을 잇는다
    // (양성). 그 밖의 수식어·절 경계·문장 경계는 종전대로 잇지 않는다(음성).
    //
    // 양성: `제3호도 제외하지 아니하고 제4호도 적용한다`.
    let t = "「갑법」 제5조제1항 각 호(제3호도 제외하지 아니하고 제4호도 적용한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 양성: `제3호만 제외하지 아니하고 제4호를 적용한다`.
    let t = "「갑법」 제5조제1항 각 호(제3호만 제외하지 아니하고 제4호를 적용한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 양성: `제3호의 규정은 제외하지 아니하고 제4호를 적용한다`.
    let t =
        "「갑법」 제5조제1항 각 호(제3호의 규정은 제외하지 아니하고 제4호를 적용한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 양성: 보조사·주어 수식은 포함 앵커에도 똑같이 적용된다.
    let t = "「갑법」 제5조제1항 각 호(제3호도 포함하고 제4호를 적용한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    let t = "「갑법」 제5조제1항 각 호(제3호의 규정은 포함하고 제4호를 적용한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성 대조: 허용한 수식(`의 규정`+조사) 밖의 말이 끼면 잇지 않는다.
    let t =
        "「갑법」 제5조제1항 각 호(제3호의 사업자는 제외하지 아니하고 제4호를 적용한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    let t = "「갑법」 제5조제1항 각 호(제3호의 규정 제외하지 아니하고 제4호를 적용한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성 대조: 보조사 앵커여도 절 경계·문장 경계(`。`) 너머는 잇지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호도 제외하지 아니한다)의 사업자는 다음 각 호 중 제4호에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    let t = "「갑법」 제5조제1항 각 호(제3호도 제외하지 아니한다)。 제4호에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));
}

#[test]
fn neg_incl_anchor_repeated_subject_modifier_not_chained() {
    // #230 validNB2 회귀 핀: 반복 수식 `의 규정의 규정`+조사는 사슬을
    // 잇지 않는다. `의 규정` 접두는 한 번만 걷으므로, 접두를 두 번 걷는
    // 뮤테이션(`의규정의규정은`→`의규정은`→`는`)이 이 시험에 잡힌다.
    //
    // 양성 대조: 수식 한 번(`의 규정은`)은 잇는다.
    let t = "「갑법」 제5조제1항 각 호(제3호의 규정은 제외하지 아니하고 제4호를 적용한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성: 수식 두 번(`의 규정의 규정은`)은 잇지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호의 규정의 규정은 제외하지 아니하고 제4호를 적용한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성: 포함 앵커에도 똑같이 적용된다.
    let t = "「갑법」 제5조제1항 각 호(제3호의 규정의 규정은 포함하고 제4호를 적용한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));
}

#[test]
fn neg_incl_anchor_remaining_particle_forms_chain() {
    // #230 validNB3: 제외 부정·포함 앵커 앞의 잔여 보조사 형태
    // `만으로는`·`까지`·`조차`·`에서는`도 조사 자리로 본다. 종전에는
    // 한 글자 조사만 인정해 `제3호만으로는 제외하지 아니하고 제4호…`의
    // 제4호가 조용히 소실됐다.
    for form in ["만으로는", "까지", "조차", "에서는"] {
        let t = format!(
            "「갑법」 제5조제1항 각 호(제3호{form} 제외하지 아니하고 제4호를 적용한다)에 따른다."
        );
        assert!(has(&t, 5000, 1, 3000, 0), "{form}: {:?}", targets(&t));
        assert!(has(&t, 5000, 1, 4000, 0), "{form}: {:?}", targets(&t));
    }

    // 양성: `의 규정`+복수 조사 조합도 잇는다.
    let t = "「갑법」 제5조제1항 각 호(제3호의 규정만으로는 제외하지 아니하고 제4호를 적용한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성 대조: 복수 조사 뒤에 수식어가 끼면 잇지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호까지의 사업자는 제외하지 아니하고 제4호를 적용한다)에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));

    // 음성 대조: 문장 경계(`。`) 너머는 잇지 않는다.
    let t = "「갑법」 제5조제1항 각 호(제3호조차 제외하지 아니한다)。 제4호에 따른다.";
    assert!(has(t, 5000, 1, 3000, 0), "{:?}", targets(t));
    assert!(!has(t, 5000, 1, 4000, 0), "{:?}", targets(t));
}
