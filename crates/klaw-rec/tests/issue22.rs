//! 이슈 klaw-verify#22 (원본 klaw-lean4#821): klaw-rec 후속 경계의 양성/음성 대조 회귀 시험 (INV-10).

use klaw_rec::qty::quantities_ex;
use klaw_rec::rec::{expiry_of, extract_ord_deleg_law, law_ctx, load_ord_deleg, parse_expired};
use klaw_rec::text::{canon, cond_atom, family_key, lemma, level_of};
use serde_json::{json, Value};
use std::collections::HashSet;

fn kinds(text: &str) -> Vec<&'static str> {
    quantities_ex(text)
        .unwrap()
        .0
        .into_iter()
        .map(|(k, _)| k)
        .collect()
}

#[test]
fn qty_period_before_needs_standalone_mae() {
    // 양성: `매 3일마다` 는 주기라 수량에서 뺀다
    assert!(kinds("매 3일마다 신고한다").is_empty(), "매 3일마다");
    // 음성: `판매`·`구매` 의 끝 글자 `매` 때문에 수량이 사라지면 안 된다
    assert_eq!(kinds("판매 100만원 이하로 한다"), vec!["won"]);
    assert_eq!(kinds("구매 3일 이내로 한다"), vec!["day"]);
}

#[test]
fn qty_unit_needs_word_boundary() {
    // 양성: 조사·꾸밈말이 붙은 진짜 수량은 살린다
    assert_eq!(kinds("3일 이내로 한다"), vec!["day"]);
    assert_eq!(kinds("3일을 초과하여 보유할 수 없다"), vec!["day"]);
    assert_eq!(kinds("3년간 보존하여야 한다"), vec!["month"]);
    assert_eq!(kinds("10명 이상이 신청한다"), vec!["person"]);
    // 음성: 단위 뒤에 다른 낱말이 이어지면 수량이 아니다
    for (txt, kind) in [
        ("3원칙을 따른다", "won"),
        ("3주식회사로 본다", "day"),
        ("3시간표를 붙인다", "minute"),
        ("3명칭을 쓴다", "person"),
        ("제3분과위원회에서 의결한다", "minute"),
        ("3인분을 제공한다", "person"),
    ] {
        let got = kinds(txt);
        assert!(!got.contains(&kind), "{txt}: {got:?}");
    }
    // 양성: 내·째·차·분(기간 몫)·사이 같은 진짜 후행 형태는 살린다 (#22 리뷰)
    for txt in [
        "3일내에 신고한다",
        "3일째에 신고한다",
        "3년차에 신고한다",
        "3개월분을 지급한다",
        "3일분 급여를 지급한다",
        "3일사이에 신고한다",
        "3일전까지 신고한다",
        "3명만으로 구성한다",
        "3년간의 보존 기간",
        "기한은 3일이고 보관도 3일이다",
    ] {
        assert!(!kinds(txt).is_empty(), "{txt}");
    }
    // 음성: 접미 접두 일치로 통과하던 다른 낱말은 수량이 아니다 (#22 리뷰)
    for txt in ["3일전망을 본다", "3명만세를 부른다", "3년간격을 둔다"] {
        assert!(kinds(txt).is_empty(), "{txt}: {:?}", kinds(txt));
    }
    // 음성: 달력의 달(`3월에 시행`)은 기간 수량이 아니다. 양성: `3개월` 은 기간이다
    assert!(
        !kinds("3월에 시행한다").contains(&"month"),
        "{:?}",
        kinds("3월에 시행한다")
    );
    let (qm, _) = quantities_ex("3개월 이내로 한다").unwrap();
    assert_eq!(qm.len(), 1);
    assert_eq!(qm[0].0, "month");
}

#[test]
fn qty_same_exact_value_twice_survives_but_distinct_values_drop() {
    // 양성: 같은 정확값이 두 번 나와도 값이 같으면 살린다
    let (q, d) = quantities_ex("기한은 3일이고 보관도 3일이다").unwrap();
    assert_eq!(d, 0, "같은 값은 충돌이 아니다");
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].0, "day");
    assert_eq!(q[0].1.lo, num_bigint::BigInt::from(3).into());
    assert_eq!(q[0].1.hi, Some(num_bigint::BigInt::from(3).into()));
    // 음성: 서로 다른 정확값이 둘이면 종류를 버리고 버린 수에 센다
    let (q, d) = quantities_ex("기한은 3일 또는 5일이다").unwrap();
    assert!(q.is_empty(), "{q:?}");
    assert_eq!(d, 1);
}

#[test]
fn skip_title_is_not_a_substring_match() {
    let mk = |title: &str| {
        json!({"id": "L1", "name": "시험법", "kind": "법률", "org": "", "sha256": "abc",
               "articles": [{"code": 1000, "title": title, "text": "", "deleted": false, "paras": []}]})
    };
    // 양성: 제목이 정확히 `목적` 이면 정의·목적 조라 건너뛴다
    assert!(law_ctx(&mk("목적"), None, None)
        .unwrap()
        .skip_arts
        .contains(&1000));
    // 음성: `목적 외 사용 금지`·`정의로운 처분` 은 목적·정의 조가 아니다
    assert!(!law_ctx(&mk("목적 외 사용 금지"), None, None)
        .unwrap()
        .skip_arts
        .contains(&1000));
    assert!(!law_ctx(&mk("정의로운 처분"), None, None)
        .unwrap()
        .skip_arts
        .contains(&1000));
}

#[test]
fn parse_expired_rejects_bad_shape_and_dates_and_item_only_row_matches() {
    // 양성
    let rows = parse_expired(Some(&json!([[1000, 0, 0, [2020, 2, 29], true]]))).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(parse_expired(None).unwrap().is_empty());
    // 음성: 없는 날짜(13월·2월 30일), 참거짓 아닌 passed, 모양 오류
    for bad in [
        json!([[1000, 0, 0, [2020, 13, 1], true]]),
        json!([[1000, 0, 0, [2021, 2, 29], true]]),
        json!([[1000, 0, 0, [2020, 1, 1], "yes"]]),
        json!([[1000, 0, 0, [2020, 1]]]),
        json!([["x", 0, 0, [2020, 1, 1], true]]),
        // 여분 원소·음수 좌표·연도 0 은 엄격 검증에서 거부한다 (#22 리뷰)
        json!([[1000, 0, 0, [2020, 1, 1], true, "junk"]]),
        json!([[-5, -1, -2, [0, 2, 29], true]]),
        json!([[1000, 0, 0, [0, 1, 1], true]]),
        json!({"not": "a list"}),
    ] {
        assert!(parse_expired(Some(&bad)).is_err(), "{bad}");
    }
    // 호만 지정한 행(항 0·호 5)이 항이 있는 실제 호에 닿는다
    let rows = parse_expired(Some(&json!([[1000, 0, 5, [2020, 1, 1], true]]))).unwrap();
    assert_eq!(expiry_of(&rows, 1000, 1, 5), Some([2020, 1, 1]));
    assert_eq!(
        expiry_of(&rows, 1000, 1, 6),
        None,
        "다른 호에는 걸리지 않는다"
    );
    // 항 0·호 0 은 조 전체
    assert_eq!(expiry_of(&rows, 1001, 0, 0), None);
    let all = parse_expired(Some(&json!([[1000, 0, 0, [2020, 1, 1], true]]))).unwrap();
    assert_eq!(expiry_of(&all, 1000, 2, 3), Some([2020, 1, 1]));
    // 양성 대조: passed=false 면 만료가 아니다
    let not_passed = parse_expired(Some(&json!([[1000, 0, 0, [2020, 1, 1], false]]))).unwrap();
    assert_eq!(expiry_of(&not_passed, 1000, 1, 0), None);
}

#[test]
fn ord_deleg_forms_prohibitions_deleted_items_and_snippet() {
    let mk = |para_items: Value, para_text: &str| {
        json!({"id": "ORD1", "name": "시험법", "kind": "법률", "org": "", "sha256": "abc",
        "articles": [{"code": 1000, "text": "", "deleted": false, "paras": [
            {"no": 1, "text": para_text, "deleted": false, "items": para_items}
        ]}]})
    };
    // 양성: 조례로써·조례에 의하여 도 위임이다. 뒤 절의 금지 대상 언급·이중부정도 위임이다 (#22 리뷰)
    for form in [
        "조례로써 정하는 사항",
        "조례에 의하여 정하는 사항",
        "조례에서 정한다",
        "조례로 정하는 사항은 금지행위와 구분한다",
        "조례로 정하는 것을 금지하지 아니한다",
        "조례로 정하는 바에 따라 금지한다",
        "조례로 정하는 바에 따라 금지행위를 고시한다",
        "조례로 정하는 것은 할 수 있다",
        "조례로 정하는 것을 허용한다",
    ] {
        let out = extract_ord_deleg_law(&mk(json!([]), form)).unwrap();
        assert_eq!(out.len(), 1, "{form}");
    }
    // 음성: 금지 문장은 위임이 아니다
    for form in [
        "조례로 정하는 것을 금지한다",
        "조례에서 정하는 것은 금지한다",
        "조례로 정하는 것을 원칙적으로 금지한다",
        "조례로 정하는 것은 할 수 없다",
        "조례로 정하는 것을 하지 못한다",
        "조례로 정하는 것을 허용하지 아니한다",
        "조례로 정하는 것을 허용하지 않는다",
        "조례로 정하는 것은 허용되지 아니한다",
    ] {
        let out = extract_ord_deleg_law(&mk(json!([]), form)).unwrap();
        assert!(out.is_empty(), "{form}");
    }
    // 음성: 삭제된 호·목의 위임은 적중하지 않는다
    let del = mk(
        json!([
            {"text": "조례로 정하는 사항", "deleted": true, "subs": []},
            {"text": "", "deleted": false, "subs": [{"text": "조례로 정하는 사항", "deleted": true}]}
        ]),
        "",
    );
    assert!(extract_ord_deleg_law(&del).unwrap().is_empty());
    // 양성: 삭제되지 않은 호·목은 적중한다
    let live = mk(
        json!([{"text": "", "deleted": false, "subs": [{"text": "조례가 정하는 사항", "deleted": false}]}]),
        "",
    );
    assert_eq!(extract_ord_deleg_law(&live).unwrap().len(), 1);
    // 발췌는 위임 표현 자리부터 뽑는다(앞이 길어도 표현이 빠지지 않는다)
    let long = format!("{} 조례에서 정하는 사항", "가".repeat(200));
    let out = extract_ord_deleg_law(&mk(json!([]), &long)).unwrap();
    let sn = out[0].3["snippet"].as_str().unwrap();
    assert!(sn.contains("조례에서 정하는"), "{sn}");
    assert!(sn.chars().count() <= 120);
}

#[test]
fn load_ord_deleg_reports_missing_file_and_bad_law_name() {
    let d = std::env::temp_dir().join(format!("klaw_rec_ord_deleg_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    // 음성: 없는 파일
    let missing = d.join("none.jsonl");
    assert!(load_ord_deleg(missing.to_str().unwrap()).is_err());
    // 음성: law_name 이 글이 아님
    let bad = d.join("bad.jsonl");
    std::fs::write(&bad, "{\"law_name\": 123}\n").unwrap();
    assert!(load_ord_deleg(bad.to_str().unwrap())
        .unwrap_err()
        .contains("law_name"));
    // 양성: 올바른 목록
    let good = d.join("good.jsonl");
    std::fs::write(&good, "{\"law_name\": \" 시험 법\"}\n").unwrap();
    let od = load_ord_deleg(good.to_str().unwrap()).unwrap().unwrap();
    let names: HashSet<&String> = od.names.iter().collect();
    assert!(names.iter().any(|n| n.as_str() == "시험법"));
    let _ = std::fs::remove_dir_all(&d);
}

fn base_law() -> Value {
    json!({"id": "L1", "name": "시험법", "kind": "법률", "org": "", "sha256": "abc",
           "articles": [{"code": 1000, "title": "", "text": "", "deleted": false, "paras": []}]})
}

fn row(unit: &str, art: i64, para: i64, item: i64, sent: i64, text: &str, ir: Value) -> Value {
    json!({"law": "L1", "art": art, "para": para, "item": item, "mok": 0, "sent": sent, "unit": unit,
           "role": "main", "ok": true, "text": text, "refs": [], "readings": 1, "ir": [ir]})
}

#[test]
fn fold_items_applies_cond_and_np_together() {
    let law = base_law();
    let rows = vec![
        row(
            "para",
            1000,
            1,
            0,
            0,
            "신청인은 다음 각 호의 경우 다음 각 호의 서류를 제출하여야 한다.",
            json!({"mod": "OBL", "subj": "신청인", "act": "제출해야", "verb": "제출하", "obj": "다음 각 호의 서류",
                   "args": [], "conds": ["다음 각 호의 경우"], "excs": []}),
        ),
        row(
            "item",
            1000,
            1,
            1000,
            0,
            "공사를 하는 경우 공사 서류",
            json!({"mod": "ITEM", "cond": "공사를 하는 경우", "np": "공사 서류"}),
        ),
    ];
    let (_st, recs) = klaw_rec::process_rows(&law, &rows, None, None, None).unwrap();
    let folded: Vec<&Value> = recs
        .norms
        .iter()
        .filter(|n| n.get("folded") == Some(&json!(true)))
        .collect();
    assert_eq!(folded.len(), 1, "{:?}", recs.norms);
    let conds = folded[0]["conds"].to_string();
    assert!(
        conds.contains("공사") && !conds.contains("다음"),
        "조건이 치환돼야 한다: {}",
        folded[0]["conds"]
    );
    let act = folded[0]["act"].as_str().unwrap();
    assert!(
        act.contains("공사서류"),
        "명사구도 치환돼야 한다(다음 각 호가 남지 않는다): {act}"
    );
}

#[test]
fn fold_items_over_former_cap_still_folds_every_item() {
    // 음성(회귀): 호가 옛 상한 25개를 넘으면 침묵 무접힘이라
    // 26개 이상인 항의 규범이 "다음 각 호" 원문 그대로 남았다 (#22 잔여).
    for n in [25_i64, 26, 100] {
        let law = base_law();
        let mut rows = vec![row(
            "para",
            1000,
            1,
            0,
            0,
            "신청인은 다음 각 호의 경우 서류를 제출하여야 한다.",
            json!({"mod": "OBL", "subj": "신청인", "act": "제출해야", "verb": "제출하", "obj": "서류",
                   "args": [], "conds": ["다음 각 호의 경우"], "excs": []}),
        )];
        for i in 1..=n {
            rows.push(row(
                "item",
                1000,
                1,
                i * 1000,
                0,
                &format!("경우{i}에 해당하는 경우"),
                json!({"mod": "ITEM", "cond": format!("경우{i}에 해당하는 경우"), "np": ""}),
            ));
        }
        let (_st, recs) = klaw_rec::process_rows(&law, &rows, None, None, None).unwrap();
        let folded: Vec<&Value> = recs
            .norms
            .iter()
            .filter(|x| x.get("folded") == Some(&json!(true)))
            .collect();
        assert_eq!(folded.len(), n as usize, "호 {n}개 전부 접혀야 한다");
        assert!(
            folded
                .iter()
                .all(|x| !x["conds"].to_string().contains("다음")),
            "접힌 레코드에 다음 각 호가 남으면 안 된다"
        );
    }
    // 양성 대조: "다음 각 호" 참조가 없는 항은 호가 많아도 접지 않는다.
    let law = base_law();
    let mut rows = vec![row(
        "para",
        1000,
        1,
        0,
        0,
        "신청인은 서류를 제출하여야 한다.",
        json!({"mod": "OBL", "subj": "신청인", "act": "제출해야", "verb": "제출하", "obj": "서류",
               "args": [], "conds": [], "excs": []}),
    )];
    for i in 1..=30_i64 {
        rows.push(row(
            "item",
            1000,
            1,
            i * 1000,
            0,
            &format!("경우{i}에 해당하는 경우"),
            json!({"mod": "ITEM", "cond": format!("경우{i}에 해당하는 경우"), "np": ""}),
        ));
    }
    let (_st, recs) = klaw_rec::process_rows(&law, &rows, None, None, None).unwrap();
    assert!(
        recs.norms
            .iter()
            .all(|x| x.get("folded") != Some(&json!(true))),
        "참조 없는 항을 접으면 안 된다: {:?}",
        recs.norms
    );
}

#[test]
fn deadlines_dedupe_and_skip_zero_day() {
    let law = base_law();
    let text = "신청인은 신청일 10일 전까지 통보하여야 한다.";
    let rows = vec![
        row(
            "item",
            1000,
            1,
            1000,
            0,
            text,
            json!({"mod": "ITEM", "cond": "", "np": ""}),
        ),
        row(
            "mok",
            1000,
            1,
            1000,
            0,
            text,
            json!({"mod": "ITEM", "cond": "", "np": ""}),
        ),
        row(
            "para",
            1000,
            2,
            0,
            0,
            "신청인은 신청일 0일 전까지 통보하여야 한다.",
            json!({"mod": "ITEM", "cond": "", "np": ""}),
        ),
    ];
    let (_st, recs) = klaw_rec::process_rows(&law, &rows, None, None, None).unwrap();
    assert_eq!(
        recs.dls.len(),
        1,
        "호·목 중복은 하나만, 0일 기한은 뺀다: {:?}",
        recs.dls
    );
    assert_eq!(recs.dls[0]["w"], -10);
}

#[test]
fn prohibition_delegation_is_extracted() {
    let law = base_law();
    let rows = vec![row(
        "para",
        1000,
        1,
        0,
        0,
        "대통령령으로 정하는 행위를 하여서는 아니 된다.",
        json!({"mod": "PROH", "subj": "신청인", "act": "행위", "verb": "행사하", "obj": "",
               "args": ["대통령령으로 정하는 행위"], "conds": [], "excs": []}),
    )];
    let (_st, recs) = klaw_rec::process_rows(&law, &rows, None, None, None).unwrap();
    let n = recs
        .norms
        .iter()
        .find(|n| n["mod"] == "PROH")
        .expect("PROH norm");
    assert!(
        n["deleg"].to_string().contains("위임:대통령령"),
        "{}",
        n["deleg"]
    );
    // 음성 대조: 위임 표현이 없으면 deleg 가 비어 있다
    let rows2 = vec![row(
        "para",
        1000,
        1,
        0,
        0,
        "신청인은 하여서는 아니 된다.",
        json!({"mod": "PROH", "subj": "신청인", "act": "행위", "verb": "행사하", "obj": "",
               "args": [], "conds": [], "excs": []}),
    )];
    let (_st, recs2) = klaw_rec::process_rows(&law, &rows2, None, None, None).unwrap();
    let n2 = recs2.norms.iter().find(|n| n["mod"] == "PROH").unwrap();
    assert_eq!(n2["deleg"], json!([]));
}

#[test]
fn unbalanced_paren_qty_counts_as_dropped() {
    let law = base_law();
    let mk = |text: &str| {
        vec![row(
            "para",
            1000,
            1,
            0,
            0,
            text,
            json!({"mod": "OBL", "subj": "신청인", "act": "신고해야", "verb": "신고하", "obj": "",
                   "args": [], "conds": [], "excs": []}),
        )]
    };
    // 음성: 괄호 짝이 안 맞으면 수량을 내지 않되 버린 수에 센다 (#22 리뷰)
    let (st, recs) = klaw_rec::process_rows(
        &law,
        &mk("신청인은 3일 이내에 (신고하여야 한다."),
        None,
        None,
        None,
    )
    .unwrap();
    assert!(recs.qtys.is_empty(), "{:?}", recs.qtys);
    assert_eq!(recs.qty_dropped, 1);
    assert_eq!(st["qty_drop"], json!(1));
    // 양성 대조: 괄호가 없으면 수량이 남고 버린 수는 0이다
    let (st, recs) = klaw_rec::process_rows(
        &law,
        &mk("신청인은 3일 이내에 신고하여야 한다."),
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(recs.qtys.len(), 1, "{:?}", recs.qtys);
    assert_eq!(recs.qty_dropped, 0);
    assert_eq!(st["qty_drop"], json!(0));
}

#[test]
fn level_family_key_and_lemma_edges() {
    // 시행규칙 종류가 자치규칙(6)으로 떨어지지 않는다
    assert_eq!(level_of(Some("시행규칙"), Some("○법 시행규칙")), 3);
    assert_eq!(
        level_of(Some("시행규칙"), Some("서울특별시 조례 시행규칙")),
        6
    );
    assert_eq!(level_of(Some("규칙"), Some("○○군 규칙")), 6);
    assert_eq!(level_of(Some("법률"), Some("민법")), 1);
    // 시행령 단독 이름의 가족 열쇠가 빈 글이 되지 않는다
    assert_eq!(family_key("시행령"), "시행령");
    assert_eq!(family_key("민법 시행령"), "민법");
    assert_eq!(family_key("법 시행규칙"), "법");
    // 동사 원형화가 신청한다·신청하를 같은 줄기로 맞춘다
    assert_eq!(lemma("신청한다"), lemma("신청하"));
    assert_eq!(lemma("신청한다"), "신청");
    // 한다·된다 단독 입력의 원형이 빈 글이 되지 않는다 (#22 리뷰)
    assert_eq!(lemma("한다"), "한다");
    assert_eq!(lemma("된다"), "된다");
}

#[test]
fn canon_keeps_noun_final_syllable_but_strips_endings() {
    // 음성: 명사 끝 글자(한·인·이·가·지·면)를 어미로 오인해 지우면
    // 서로 다른 조건 원자가 한 글자로 충돌한다 (#22 잔여).
    for noun in [
        "제한", "법인", "개인", "북한", "국가", "회의", "유지", "화면",
    ] {
        assert_eq!(canon(noun), noun, "{noun}");
    }
    // 음성: 어미를 한 번 떼고 난 뒤 명사 끝 글자까지 연쇄로 떼지 않는다.
    for (input, want) in [
        ("제한된", "제한"),
        ("법인인", "법인"),
        ("신청인인", "신청인"),
        ("사용제한된", "사용제한"),
        ("외국인인", "외국인"),
        ("회의는", "회의"),
        ("국가인", "국가"),
        ("현상유지하는", "현상유지"),
        ("제한이", "제한"),
        ("법인이", "법인"),
    ] {
        assert_eq!(canon(input), want, "{input}");
    }
    // 양성: 진짜 어미·조사는 여전히 떼어 같은 원자로 맞춘다.
    for (input, want) in [
        ("공개하지", "공개"),
        ("공개한", "공개"),
        ("공개된", "공개"),
        ("공개하는", "공개"),
        ("공개하면", "공개"),
        ("신청한", "신청"),
        ("제한한", "제한"),
        ("자격이", "자격"),
        ("공개하지는", "공개"),
    ] {
        assert_eq!(canon(input), want, "{input}");
    }
    // 양성/음성 대조: 조건 원자에서도 제한·법인 조건이 한 글자로 접히지 않고,
    // 어미만 다른 같은 조건은 같은 원자가 된다.
    assert_eq!(cond_atom("제한된 경우"), ("제한".to_string(), false));
    assert_eq!(cond_atom("법인인 경우"), ("법인".to_string(), false));
    assert_eq!(cond_atom("공개한 경우").0, "공개");
}

#[test]
fn nonstandard_fam_alias_ambiguity_and_purpose_cite_do_not_fix_parent() {
    let mk = |arts: Value| {
        json!({"id": "REG22", "name": "시험보수규정", "kind": "대통령령", "org": "",
               "articles": arts})
    };
    let art = |code: i64, text: &str| json!({"code": code, "title": "", "text": text, "deleted": false, "paras": []});
    // 양성: 법령 전체 약칭이 하나면 그 모법이 법령군이다.
    let one = mk(json!([
        art(
            1000,
            "이 영은 「국가공무원법」(이하 \"법\"이라 한다)에서 위임된 사항을 규정한다."
        ),
        art(2000, "법 제5조에 따라 수당을 지급한다.")
    ]));
    assert_eq!(law_ctx(&one, None, None).unwrap().fam, "국가공무원법");
    // 음성: 조 한정 약칭이 먼저 나와도 법령 전체 모법으로 확정하지 않는다.
    // 뒤 조의 법령 전체 약칭이 모법이다 (첫 적중 고정 방지).
    let scoped_first = mk(json!([
        art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
        art(
            2000,
            "「지방공무원법」(이하 이 조에서 \"법\"이라 한다) 제5조를 준용한다."
        ),
        art(
            3000,
            "「국가공무원법」(이하 \"법\"이라 한다) 제6조에 따라 수당을 지급한다."
        )
    ]));
    assert_eq!(
        law_ctx(&scoped_first, None, None).unwrap().fam,
        "국가공무원법"
    );
    // 양성: 제1조 법령 전체 약칭은 뒤 조의 다른 법 약칭보다 우선한다.
    let early = mk(json!([
        art(
            1000,
            "이 영은 「국가공무원법」(이하 \"법\"이라 한다)에서 위임된 사항을 규정한다."
        ),
        art(
            5000,
            "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다."
        )
    ]));
    assert_eq!(law_ctx(&early, None, None).unwrap().fam, "국가공무원법");
    // 음성: 제1·2조 정의 없이 서로 다른 법이 둘 다 법령 전체 약칭 \"법\"이면
    // 첫 적중으로 확정하지 않고 자기 이름으로 격리한다.
    let ambig = mk(json!([
        art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
        art(
            3000,
            "「국가공무원법」(이하 \"법\"이라 한다) 제6조에 따라 수당을 지급한다."
        ),
        art(
            5000,
            "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다."
        )
    ]));
    assert_eq!(law_ctx(&ambig, None, None).unwrap().fam, "시험보수규정");
    // 음성: 제1조 유일 인용이 목적 인용뿐이면 모법으로 확정하지 않는다.
    let purpose = mk(json!([art(
        1000,
        "이 영은 「국가공무원법」의 목적을 달성하기 위하여 필요한 사항을 규정함을 목적으로 한다."
    )]));
    assert_eq!(law_ctx(&purpose, None, None).unwrap().fam, "시험보수규정");
    // 양성: 제1조 위임 인용은 목적 문장 안에 있어도 모법이다.
    let deleg = mk(json!([
        art(1000, "이 영은 「국가공무원법」에서 위임된 사항과 그 시행에 필요한 사항을 규정함을 목적으로 한다.")
    ]));
    assert_eq!(law_ctx(&deleg, None, None).unwrap().fam, "국가공무원법");
    // 양성: 목적 인용과 위임 인용이 함께 있으면 위임 쪽이 모법이다.
    let both = mk(json!([
        art(1000, "이 영은 「지방공무원법」의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정함을 목적으로 한다.")
    ]));
    assert_eq!(law_ctx(&both, None, None).unwrap().fam, "국가공무원법");
    // 음성 (#123 blk-1): 괄호 삽입이 있어도 목적 인용은 모법 확정이 아니다.
    for text in [
        "이 영은 「지방공무원법」(이하 같다)의 목적을 달성하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 이 조에서 \"법\"이라 한다)의 목적을 달성하기 위하여 필요한 사항을 규정한다.",
        // 목적 구절 없는 제1조 한정 약칭도 후보로 새지 않는다.
        "이 영은 보수에 관한 사항을 정하되, 제2항에 한하여 「지방공무원법」(이하 이 조에서 \"법\"이라 한다) 제5조를 준용한다.",
        "이 영은 보수를 정하되 「지방공무원법」(이하 이 장에서 \"법\"이라 한다) 제5조를 참고한다.",
        "이 영은 보수를 정하되 「지방공무원법」(이하 이 항에서 \"법\"이라 한다) 제5조를 참고한다.",
        "이 영은 보수를 정하되 「지방공무원법」(이하 이 호에서는 \"법\"이라 한다) 제5조를 참고한다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "시험보수규정", "{text}");
    }
    // 양성: `의 목적물`은 목적 인용이 아니고, `이 영에서` 약칭은 법령 전체 약칭이다.
    let obj = mk(json!([art(
        1000,
        "이 영은 「국가공무원법」의 목적물을 관리하기 위하여 필요한 사항을 규정한다."
    )]));
    assert_eq!(law_ctx(&obj, None, None).unwrap().fam, "국가공무원법");
    let whole = mk(json!([
        art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
        art(
            3000,
            "「국가공무원법」(이하 이 영에서 \"법\"이라 한다) 제6조에 따라 수당을 지급한다."
        )
    ]));
    assert_eq!(law_ctx(&whole, None, None).unwrap().fam, "국가공무원법");
    // 양성: 모호 약칭이어도 제1조 유일 위임 인용이 한쪽과 일치하면 그쪽이다.
    let tie = mk(json!([
        art(1000, "이 영은 「국가공무원법」에서 위임된 사항을 규정한다."),
        art(
            3000,
            "「국가공무원법」(이하 \"법\"이라 한다) 제6조에 따라 수당을 지급한다."
        ),
        art(
            5000,
            "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다."
        )
    ]));
    assert_eq!(law_ctx(&tie, None, None).unwrap().fam, "국가공무원법");
    // 음성 (pickle blk-1 잔여): 대괄호 삽입·목적 전용 약칭 선언도 모법 확정이 아니다.
    for text in [
        "이 영은 「국가공무원법」[이하 \"법\"이라 한다]의 목적을 달성하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다)의 목적을 달성하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「국가공무원법」 목적을 달성하기 위하여 필요한 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "시험보수규정", "{text}");
    }
    // 양성: 목적 약칭과 위임 인용이 함께 있으면 위임 쪽이 모법이다.
    let purpose_alias_deleg = mk(json!([
        art(1000, "이 영은 「지방공무원법」(이하 \"법\"이라 한다)의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.")
    ]));
    assert_eq!(
        law_ctx(&purpose_alias_deleg, None, None).unwrap().fam,
        "국가공무원법"
    );
    // 양성: 제2조의2 정의 약칭도 조기 정의로 우선한다.
    let early_branch = mk(json!([
        art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
        art(
            2002,
            "「국가공무원법」(이하 \"법\"이라 한다) 제6조에 따라 수당을 지급한다."
        ),
        art(
            5000,
            "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다."
        )
    ]));
    assert_eq!(
        law_ctx(&early_branch, None, None).unwrap().fam,
        "국가공무원법"
    );
    // 양성: 제1조 위임 인용이 뒤 조 단독 약칭보다 우선한다.
    let deleg_vs_alias = mk(json!([
        art(1000, "이 영은 「국가공무원법」에서 위임된 사항을 규정한다."),
        art(
            5000,
            "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다."
        )
    ]));
    assert_eq!(
        law_ctx(&deleg_vs_alias, None, None).unwrap().fam,
        "국가공무원법"
    );
    // 양성: `의 목적사업`은 목적 인용이 아니다.
    let purpose_biz = mk(json!([art(
        1000,
        "이 영은 「국가공무원법」의 목적사업을 지원하기 위하여 필요한 사항을 규정한다."
    )]));
    assert_eq!(
        law_ctx(&purpose_biz, None, None).unwrap().fam,
        "국가공무원법"
    );
    // 음성 (BLK-1): 닫는 괄호 앞 공백·마침표·부연 절, 연속 괄호 블록이
    // 있어도 제1조 목적 전용 약칭·인용은 모법 확정이 아니다.
    for text in [
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 )의 목적을 달성하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다.)의 목적을 달성하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다, 이하 같다)의 목적을 달성하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」(법률 제1000호)(이하 \"법\"이라 한다)의 목적을 달성하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」[법률 제1000호][이하 \"법\"이라 한다]의 목적을 달성하기 위하여 필요한 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "시험보수규정", "{text}");
    }
    // 양성 (BLK-1): 목적 전용 약칭의 괄호 변형이 실제 위임 모법을 탈취하지 않는다.
    for text in [
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다.)의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 )의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(법률 제1000호)(이하 \"법\"이라 한다)의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "국가공무원법", "{text}");
    }
    // 양성 (BLK-2): 대괄호 법령 전체 약칭도 수집한다. 뒤 조 준용 약칭에
    // 모법이 탈취되지 않는다.
    let bracket_alias = mk(json!([
        art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
        art(
            2000,
            "「국가공무원법」[이하 \"법\"이라 한다] 제6조에 따라 수당을 지급한다."
        )
    ]));
    assert_eq!(
        law_ctx(&bracket_alias, None, None).unwrap().fam,
        "국가공무원법"
    );
    let bracket_early = mk(json!([
        art(1000, "이 영은 「국가공무원법」[이하 \"법\"이라 한다]에서 위임된 사항과 「행정절차법」의 특례를 규정한다."),
        art(5000, "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.")
    ]));
    assert_eq!(
        law_ctx(&bracket_early, None, None).unwrap().fam,
        "국가공무원법"
    );
    // 양성: 연속 괄호 뒤 약칭 선언도 법령 전체 약칭이다.
    let consec_alias = mk(json!([art(
        1000,
        "이 영은 「국가공무원법」(법률 제1000호)(이하 \"법\"이라 한다)에서 위임된 사항을 규정한다."
    )]));
    assert_eq!(
        law_ctx(&consec_alias, None, None).unwrap().fam,
        "국가공무원법"
    );
    // 양성 (NB-1): `목적부동산`·`목적부지`·`목적과제`·`목적위반`은 목적
    // 인용이 아니므로 제1조 유일 인용이 모법이다.
    for text in [
        "이 영은 「국가공무원법」의 목적부동산을 관리하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「국가공무원법」의 목적부지를 지정하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「국가공무원법」의 목적과제를 수행하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「국가공무원법」의 목적위반 여부를 심사하기 위하여 필요한 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(
            law_ctx(&law, None, None).unwrap().fam,
            "국가공무원법",
            "{text}"
        );
    }
    // 음성 (NB-1): `목적 및 취지`·`목적 구현`·`목적 실현`도 목적 인용이다.
    for text in [
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다)의 목적 및 취지에 부합하도록 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」의 목적 구현을 위하여 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」의 목적 실현을 위하여 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」의 목적과 취지에 부합하도록 필요한 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "시험보수규정", "{text}");
    }
    // 음성 (qwen NB-1): `의 취지` 인용도 목적 전용 인용이라 모법 확정이
    // 아니다. 양성 대조: `의 취지부동산`은 취지 인용이 아니다.
    for text in [
        "이 영은 「지방공무원법」의 취지에 부합하도록 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다)의 취지를 구현하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」의 취지와 목적에 부합하도록 필요한 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "시험보수규정", "{text}");
    }
    let chwiji_obj = mk(json!([art(
        1000,
        "이 영은 「국가공무원법」의 취지부동산을 관리하기 위하여 필요한 사항을 규정한다."
    )]));
    assert_eq!(
        law_ctx(&chwiji_obj, None, None).unwrap().fam,
        "국가공무원법"
    );
    // 양성 (NB-2): 제1조 유일 위임은 뒤 조 충돌 약칭이 2개여도 우선한다.
    let deleg_vs_two = mk(json!([
        art(1000, "이 영은 「국가공무원법」에서 위임된 사항을 규정한다."),
        art(
            5000,
            "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다."
        ),
        art(
            6000,
            "「교육공무원법」(이하 \"법\"이라 한다) 제6조를 준용한다."
        )
    ]));
    assert_eq!(
        law_ctx(&deleg_vs_two, None, None).unwrap().fam,
        "국가공무원법"
    );
    // 음성 (qwen NB-2): 제2조 목적 전용 약칭도 조기 정의로 확정하지 않는다.
    let art2_purpose = mk(json!([
        art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
        art(
            2000,
            "「국가공무원법」(이하 \"법\"이라 한다)의 목적을 달성하기 위하여 필요한 사항을 정한다."
        )
    ]));
    assert_eq!(
        law_ctx(&art2_purpose, None, None).unwrap().fam,
        "시험보수규정"
    );
    // 양성 대조: 제3조 이후 운용 조항의 약칭 선언은 목적 구절이 붙어도
    // 법령 전체 약칭 근거로 유지한다.
    let art5_purpose = mk(json!([
        art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
        art(5000, "「국가공무원법」(이하 \"법\"이라 한다)의 목적을 달성하기 위하여 법 제6조에 따라 수당을 지급한다.")
    ]));
    assert_eq!(
        law_ctx(&art5_purpose, None, None).unwrap().fam,
        "국가공무원법"
    );
}

#[test]
fn issue125_delta_nested_paren_and_purpose_tail_symmetry() {
    let mk = |arts: Value| {
        json!({"id": "REG125", "name": "시험보수규정", "kind": "대통령령", "org": "",
               "articles": arts})
    };
    let art = |code: i64, text: &str| json!({"code": code, "title": "", "text": text, "deleted": false, "paras": []});
    // (#125 BLK-1 N6) 선행 중첩 괄호 블록 뒤 약칭 선언도 모법 전체 약칭으로 수집한다.
    let nested = mk(json!([
        art(1000, "이 영은 「국가공무원법」(법률 제1000호(일부개정))(이하 \"법\"이라 한다)에서 위임된 사항과 「행정절차법」의 특례를 규정한다."),
        art(5000, "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.")
    ]));
    assert_eq!(law_ctx(&nested, None, None).unwrap().fam, "국가공무원법");
    // (#125 BLK-1 N4) 닫히지 않은 약칭 괄호의 목적 전용 인용은 위임 모법을 탈취하지 않는다.
    let unclosed = mk(json!([
        art(1000, "이 영은 「지방공무원법」(이하 \"법\"이라 한다 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.")
    ]));
    assert_eq!(law_ctx(&unclosed, None, None).unwrap().fam, "국가공무원법");
    // (#125 BLK-2) 목적·취지 무조사·어절 접두 대칭: 목적 전용 인용은 모법이 아니다.
    for text in [
        "이 영은 「지방공무원법」 목적과 취지에 부합하도록 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」 취지에 부합하도록 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」의 취지 구현을 위하여 필요한 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(
            law_ctx(&law, None, None).unwrap().fam,
            "시험보수규정",
            "{text}"
        );
    }
    // 양성 대조: 복합명사(`취지부동산`)는 목적·취지 인용이 아니다.
    let chwiji_obj = mk(json!([art(
        1000,
        "이 영은 「국가공무원법」의 취지부동산을 관리하기 위하여 필요한 사항을 규정한다."
    )]));
    assert_eq!(
        law_ctx(&chwiji_obj, None, None).unwrap().fam,
        "국가공무원법"
    );
}

#[test]
fn issue125_blk1_closed_block_unclosed_alias_and_nb1_boundaries() {
    let mk = |arts: Value| {
        json!({"id": "REG125", "name": "시험보수규정", "kind": "대통령령", "org": "",
               "articles": arts})
    };
    let art = |code: i64, text: &str| json!({"code": code, "title": "", "text": text, "deleted": false, "paras": []});
    // (#125 BLK-1 B1) 닫힌 블록(`(법률 제1000호)`) 뒤 미닫힘 약칭 괄호의 목적 전용
    // 인용은 제1조 위임 모법을 탈취하지 않는다. 양성: 국가공무원법.
    let b1 = mk(json!([
        art(1000, "이 영은 「지방공무원법」(법률 제1000호)(이하 \"법\"이라 한다 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다."),
        art(5000, "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.")
    ]));
    assert_eq!(law_ctx(&b1, None, None).unwrap().fam, "국가공무원법");
    // 대조: 같은 미닫힘 약칭이 위임 꼬리이면 전체 약칭으로 수집된다.
    let b1_full = mk(json!([art(
        1000,
        "이 영은 「지방공무원법」(법률 제1000호)(이하 \"법\"이라 한다 에서 위임된 사항을 규정한다."
    )]));
    assert_eq!(law_ctx(&b1_full, None, None).unwrap().fam, "지방공무원법");
    // (#125 BLK-1 B13) 닫힌 약칭 블록 뒤에 온 미닫힘 약칭의 목적 꼬리도 조기
    // 약칭으로 수집되지 않는다. 양성: 국가공무원법.
    let b13 = mk(json!([
        art(1000, "이 영은 「지방공무원법」(이하 \"법\"이라 한다)(이하 \"법\"이라 한다 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다."),
        art(5000, "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.")
    ]));
    assert_eq!(law_ctx(&b13, None, None).unwrap().fam, "국가공무원법");
    // 대조: 위임 꼬리이면 지방공무원법.
    let b13_full = mk(json!([
        art(1000, "이 영은 「지방공무원법」(이하 \"법\"이라 한다)(이하 \"법\"이라 한다 에서 위임된 사항을 규정한다.")
    ]));
    assert_eq!(law_ctx(&b13_full, None, None).unwrap().fam, "지방공무원법");
    // (#125 BLK-1 B16) 미닫힘 한정 약칭(`이 조에서`)은 제1조 후보에서 빠진다.
    let b16 = mk(json!([
        art(1000, "이 영은 「지방공무원법」(이하 이 조에서 \"법\"이라 한다 에서 위임된 사항과 「국가공무원법」에서 위임된 사항을 규정한다."),
        art(5000, "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.")
    ]));
    assert_eq!(law_ctx(&b16, None, None).unwrap().fam, "국가공무원법");
    // 대조: 같은 문장에서 `이 조에서`가 없으면 전체 약칭으로 수집된다.
    let b16_full = mk(json!([
        art(1000, "이 영은 「지방공무원법」(이하 \"법\"이라 한다 에서 위임된 사항과 「국가공무원법」에서 위임된 사항을 규정한다."),
        art(5000, "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.")
    ]));
    assert_eq!(law_ctx(&b16_full, None, None).unwrap().fam, "지방공무원법");
    // 음성 대조: 미닫힘 한정 약칭만 있으면 모법을 확정하지 않는다.
    let b16_scoped = mk(json!([art(
        1000,
        "이 영은 「지방공무원법」(이하 이 조에서 \"법\"이라 한다 에서 위임된 사항을 규정한다."
    )]));
    assert_eq!(
        law_ctx(&b16_scoped, None, None).unwrap().fam,
        "시험보수규정"
    );
    // (#125 BLK-1 B18, 델타 회귀) 닫힌 블록 뒤 미닫힘 전체 약칭도 조기 약칭으로
    // 인정해 뒤 조 지방 약칭이 제1조 위임 후보를 탈취하지 못한다.
    let b18 = mk(json!([
        art(1000, "이 영은 「국가공무원법」(법률 제1000호)(이하 \"법\"이라 한다 에서 위임된 사항과 「행정절차법」의 특례를 규정한다."),
        art(5000, "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.")
    ]));
    assert_eq!(law_ctx(&b18, None, None).unwrap().fam, "국가공무원법");
    // 대조: 같은 문장에서 미닫힘 약칭이 없으면 뒤 조 약칭이 이긴다.
    let b18_no_alias = mk(json!([
        art(1000, "이 영은 「국가공무원법」(법률 제1000호)에서 위임된 사항과 「행정절차법」의 특례를 규정한다."),
        art(5000, "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.")
    ]));
    assert_eq!(
        law_ctx(&b18_no_alias, None, None).unwrap().fam,
        "지방공무원법"
    );
    // (#125 nb-1) 한정·전체 약칭 동시 선언은 선언 순서와 무관하게 전체 약칭을
    // 채택해 특례 인용 단독 확정을 막는다 (두 순서 모두 양성: 국가공무원법).
    for text in [
        "이 영은 「국가공무원법」(이하 \"법\"이라 한다)(이하 이 조에서 \"법\"이라 한다)에서 위임된 사항과 「행정절차법」의 특례를 규정한다.",
        "이 영은 「국가공무원법」(이하 이 조에서 \"법\"이라 한다)(이하 \"법\"이라 한다)에서 위임된 사항과 「행정절차법」의 특례를 규정한다.",
    ] {
        let law = mk(json!([
            art(1000, text),
            art(5000, "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.")
        ]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "국가공무원법", "{text}");
    }
    // 양성 대조: 전체·한정 선언이 함께 있고 다른 법이 없으면 전체 약칭이 모법이다.
    let full_and_scoped = mk(json!([
        art(1000, "이 영은 「지방공무원법」(이하 \"법\"이라 한다)(이하 이 조에서 \"법\"이라 한다)에서 위임된 사항을 규정한다.")
    ]));
    assert_eq!(
        law_ctx(&full_and_scoped, None, None).unwrap().fam,
        "지방공무원법"
    );
    // 음성 대조: 한정 선언만 있으면 전체 약칭이 아니므로 모법으로 확정하지 않는다.
    let scoped_only = mk(json!([art(
        1000,
        "이 영은 「지방공무원법」(이하 이 조에서 \"법\"이라 한다)에서 위임된 사항을 규정한다."
    )]));
    assert_eq!(
        law_ctx(&scoped_only, None, None).unwrap().fam,
        "시험보수규정"
    );
    // (#125 nb-1) 이중 괄호로 감싼 약칭 선언(`((이하 "법"이라 한다))`)도 전체
    // 약칭으로 인정한다. 양성: 특례·뒤 조 약칭이 있어도 국가공무원법.
    let double_paren = mk(json!([
        art(1000, "이 영은 「국가공무원법」((이하 \"법\"이라 한다))에서 위임된 사항과 「행정절차법」의 특례를 규정한다."),
        art(5000, "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.")
    ]));
    assert_eq!(
        law_ctx(&double_paren, None, None).unwrap().fam,
        "국가공무원법"
    );
    let double_paren_sole = mk(json!([art(
        1000,
        "이 영은 「지방공무원법」((이하 \"법\"이라 한다))에서 위임된 사항을 규정한다."
    )]));
    assert_eq!(
        law_ctx(&double_paren_sole, None, None).unwrap().fam,
        "지방공무원법"
    );
    // 음성 대조: 이중 괄호가 약칭 선언이 아니면(`((이하 같다))`) 약칭으로 수집하지 않는다.
    let double_paren_non_alias = mk(json!([
        art(1000, "이 영은 「국가공무원법」((이하 같다))에서 위임된 사항과 「행정절차법」의 특례를 규정한다."),
        art(5000, "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.")
    ]));
    assert_eq!(
        law_ctx(&double_paren_non_alias, None, None).unwrap().fam,
        "지방공무원법"
    );
}

#[test]
fn issue125_blk2_delayed_close_unclosed_purpose_tail_and_m3_coverage() {
    let mk = |arts: Value| {
        json!({"id": "REG125", "name": "시험보수규정", "kind": "대통령령", "org": "",
               "articles": arts})
    };
    let art = |code: i64, text: &str| json!({"code": code, "title": "", "text": text, "deleted": false, "paras": []});
    let later = || {
        art(
            5000,
            "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.",
        )
    };
    // (#125 BLK-1 U2a·U2b·U2c·U2g·U2h) 미닫힘 약칭 `한다` 뒤 구두점·`이하 같다`
    // 부가절이 목적 꼬리 앞에 와도 목적 전용 인용은 제1조 위임 모법을 탈취하지
    // 않는다. 양성: 국가공무원법.
    for text in [
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다. 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다, 이하 같다 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다, 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다; 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 이하 같다 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text), later()]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "국가공무원법", "{text}");
    }
    // (#125 BLK-1 U3a·U3b·U3f·U3g) 비약칭 미닫힘 괄호 삽입 뒤 목적 꼬리도 같은
    // 판정이다. 양성: 국가공무원법.
    for text in [
        "이 영은 「지방공무원법」(이하 같다 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(법률 제1000호 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(법률 제1000호, 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」[이하 같다 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」[법률 제1000호 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 같다 의 취지에 부합하도록 「국가공무원법」에서 위임된 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text), later()]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "국가공무원법", "{text}");
    }
    // (#125 BLK-1 U2d·U3d) 단독 목적 인용은 모법 확정이 아니다.
    for text in [
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다. 의 목적을 달성하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 같다 의 목적을 달성하기 위하여 필요한 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "시험보수규정", "{text}");
    }
    // (#125 BLK-1 U2j) 제2조 목적 전용 약칭이 제1조 위임 모법을 덮지 않는다.
    let u2j = mk(json!([
        art(1000, "이 영은 「국가공무원법」에서 위임된 사항을 규정한다."),
        art(2000, "「지방공무원법」(이하 \"법\"이라 한다. 의 목적을 달성하기 위하여 필요한 사항을 정한다.")
    ]));
    assert_eq!(law_ctx(&u2j, None, None).unwrap().fam, "국가공무원법");
    // (#125 BLK-2 U5b·U5b2·U5d·U5e) 닫는 괄호가 뒤로 밀린 블록은 약칭 선언으로
    // 확정하지 않고 선언 뒤 목적 꼬리를 먼저 판정한다. 양성: 국가공무원법.
    for text in [
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 의 목적을 달성하고 「국가공무원법」 제5조)에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 의 목적을 달성하고 「국가공무원법」에서 위임된 사항)을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 의 목적을 달성하고) 「국가공무원법」에서 위임된 사항을 규정한다.",
    ] {
        for law in [
            mk(json!([art(1000, text), later()])),
            mk(json!([art(1000, text)])),
        ] {
            assert_eq!(law_ctx(&law, None, None).unwrap().fam, "국가공무원법", "{text}");
        }
    }
    // (#125 BLK-2) 블록 안에 다른 `「…」` 인용만 이어져도 약칭 선언으로 확정하지
    // 않는다 — 모법을 확정하지 않고 격리한다 (INV-05).
    let delayed_quote_only = mk(json!([
        art(1000, "이 영은 「지방공무원법」(이하 \"법\"이라 한다 「국가공무원법」 제5조)에서 위임된 사항을 규정한다.")
    ]));
    assert_eq!(
        law_ctx(&delayed_quote_only, None, None).unwrap().fam,
        "시험보수규정"
    );
    // 양성 대조: 미닫힘 괄호 뒤 위임 꼬리는 전체 약칭으로 수집된다.
    for text in [
        "이 영은 「지방공무원법」(이하 같다 에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(법률 제1000호 에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 에서 위임된 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(
            law_ctx(&law, None, None).unwrap().fam,
            "지방공무원법",
            "{text}"
        );
    }
    // 음성 대조: 제1조 특례 인용과 뒤 조 약칭만 있으면 뒤 조 약칭이 이긴다.
    let no_purpose_deleg = mk(json!([
        art(1000, "이 영은 「국가공무원법」(법률 제1000호 에서 위임된 사항과 「행정절차법」의 특례를 규정한다."),
        art(5000, "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.")
    ]));
    assert_eq!(
        law_ctx(&no_purpose_deleg, None, None).unwrap().fam,
        "지방공무원법"
    );
    // (#125 nb-1 M3 피복) 제1조 후보 루프의 `!full && scoped` 분기: 한정·전체
    // 선언이 함께 있는 제1조 인용은 후보에서 빠지지 않는다. 제2조 지방 약칭이
    // 함께 있어도 제1조 후보(국가공무원법)가 확정된다.
    let mixed_candidate = mk(json!([
        art(1000, "이 영은 「국가공무원법」(이하 \"법\"이라 한다)(이하 이 조에서 \"법\"이라 한다)에서 위임된 사항을 규정한다."),
        art(2000, "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.")
    ]));
    assert_eq!(
        law_ctx(&mixed_candidate, None, None).unwrap().fam,
        "국가공무원법"
    );
    // 대조: 같은 제1조 인용이 한정 선언만 있으면 후보에서 빠져 지방 약칭이 남는다.
    let scoped_candidate = mk(json!([
        art(
            1000,
            "이 영은 「국가공무원법」(이하 이 조에서 \"법\"이라 한다)에서 위임된 사항을 규정한다."
        ),
        art(
            2000,
            "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다."
        )
    ]));
    assert_eq!(
        law_ctx(&scoped_candidate, None, None).unwrap().fam,
        "지방공무원법"
    );
}

#[test]
fn issue125_blk1_blk2_adjacent_noise_and_block_internal_purpose_regression() {
    let mk = |arts: Value| {
        json!({"id": "REG125", "name": "시험보수규정", "kind": "대통령령", "org": "",
               "articles": arts})
    };
    let art = |code: i64, text: &str| json!({"code": code, "title": "", "text": text, "deleted": false, "paras": []});
    let later = || {
        art(
            5000,
            "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.",
        )
    };
    // (#125 BLK-1 인접 변형 N2·N3·N4·N5·N6·N7·N8) 미닫힘 약칭 `한다` 뒤에
    // 전각 구두점(`。`·`、`)·말줄임표·대시·접속 부가절(`그리고`)·`이하 같음`이
    // 와도 목적 전용 인용은 제1조 위임 모법을 탈취하지 않는다. 양성: 국가공무원법.
    for text in [
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다。의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다、의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다… 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다— 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 그리고 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다, 그리고 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 이하 같음 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text), later()]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "국가공무원법", "{text}");
    }
    // (#125 BLK-1 인접 변형 N11~N16) 비약칭 미닫힘 삽입(일부개정·법률호 개정·
    // 이하 같음·연도 개정·대괄호·쉼표 병기) 뒤 목적 꼬리도 같은 판정이다.
    for text in [
        "이 영은 「지방공무원법」(일부개정 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(법률 제1000호로 개정 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 같음 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(2020년 개정 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」[일부개정 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(법률 제1000호, 일부개정 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text), later()]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "국가공무원법", "{text}");
    }
    // (#125 BLK-2 인접 변형 N17·N19·N20·N22) 지연 닫힘 블록 안 목적 구절이
    // 선언 뒤 꼬리 선두가 아니라 접속사·괄호·전각 구두점 뒤에 있어도 오염으로
    // 판정하고 목적 제외가 동작한다. 양성: 국가공무원법.
    for text in [
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 그리고 의 목적을 달성하고 「국가공무원법」 제5조)에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 그리고 의 목적을 달성하기 위하여) 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 (의 목적을 달성하고) 「국가공무원법」 제5조)에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다。의 목적을 달성하고 「국가공무원법」 제5조)에서 위임된 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text), later()]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "국가공무원법", "{text}");
    }
    // (#125 BLK-2 인접 변형 N18 단독형) 뒤 조 약칭이 없으면 지연 닫힘 블록의
    // 목적 전용 약칭을 뺀 위임 인용(국가공무원법)이 모법 후보다.
    let n18 = mk(json!([art(1000, "이 영은 「지방공무원법」(이하 \"법\"이라 한다 그리고 의 목적을 달성하고 「국가공무원법」 제5조)에서 위임된 사항을 규정한다.")]));
    assert_eq!(law_ctx(&n18, None, None).unwrap().fam, "국가공무원법");
    // INV-10 양성 대조: 닫힌 삽입·목적 명사(복합명사)·어절 내부 `목적`은
    // 목적 구절이 아니다. 양성: 국가공무원법.
    for text in [
        "이 영은 「지방공무원법」(일부개정)의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「국가공무원법」의 목적사업을 지원하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「국가공무원법」의 목적물을 관리하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「국가공무원법」의 취지부동산을 관리하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「국가공무원법」 제1조제1항제1호 가목적에 따른다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "국가공무원법", "{text}");
    }
    // 양성 대조: 위임·근거 꼬리(`에서 위임`·`에 따라`) 뒤 다른 문장의 목적
    // 구절은 그 인용을 목적 전용으로 만들지 않는다. 양성: 국가공무원법.
    for text in [
        "이 영은 「국가공무원법」에서 위임된 사항과 그 시행에 필요한 사항을 규정하고 이 영의 목적을 달성하기 위한 조치를 정한다.",
        "이 영은 「국가공무원법」에 따라 이 영의 목적을 달성하기 위하여 필요한 사항을 정한다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "국가공무원법", "{text}");
    }
    // 양성 대조: 인용 뒤 구간은 다음 `「…」` 인용 전까지만 본다. 뒤 인용의
    // 목적 구절이 앞 인용의 목적 판정에 끌려오지 않는다.
    let next_quote = mk(json!([
        art(1000, "이 영은 「국가공무원법」 제5조에 관한 사항을 정한다. 「지방공무원법」의 목적을 달성하기 위하여 필요한 사항을 정한다.")
    ]));
    assert_eq!(
        law_ctx(&next_quote, None, None).unwrap().fam,
        "국가공무원법"
    );
    // 음성 대조: 같은 전각 구두점·미닫힘 삽입 형태라도 단독 목적 인용은
    // 모법 확정이 아니다.
    for text in [
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다。의 목적을 달성하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」(일부개정 의 목적을 달성하기 위하여 필요한 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "시험보수규정", "{text}");
    }
    // 음성 대조: 지연 닫힘 블록에 다른 `「…」` 인용만 있으면 모법을 확정하지
    // 않고 격리한다 (INV-05).
    let delayed_quote_only = mk(json!([
        art(1000, "이 영은 「지방공무원법」(이하 \"법\"이라 한다 「국가공무원법」 제5조)에서 위임된 사항을 규정한다.")
    ]));
    assert_eq!(
        law_ctx(&delayed_quote_only, None, None).unwrap().fam,
        "시험보수규정"
    );
    // 양성 대조: 미닫힘 괄호 뒤 위임 꼬리는 전체 약칭으로 수집된다.
    for text in [
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(일부개정 에서 위임된 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(
            law_ctx(&law, None, None).unwrap().fam,
            "지방공무원법",
            "{text}"
        );
    }
    // (#125 BLK-2 인접 변형) 운용 조항(제5조)에서도 지연 닫힘 블록 안에 목적
    // 구절만 있고 다른 인용이 없으면 오염으로 판정해 약칭으로 확정하지 않는다.
    let later_contam = mk(json!([
        art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
        art(5000, "「지방공무원법」(이하 \"법\"이라 한다 그리고 의 목적을 달성하기 위한 사항) 제5조를 준용한다.")
    ]));
    assert_eq!(
        law_ctx(&later_contam, None, None).unwrap().fam,
        "시험보수규정"
    );
    // 양성 대조: 같은 조에서 닫힌 약칭 블록이면 그대로 모법 약칭이다.
    let later_closed = mk(json!([
        art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
        art(
            5000,
            "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다."
        )
    ]));
    assert_eq!(
        law_ctx(&later_closed, None, None).unwrap().fam,
        "지방공무원법"
    );
}

#[test]
fn issue125_blk1_direct_purpose_attachment_and_nb1_nb2_residuals_regression() {
    // Muse distinct 적대 재검증 코멘트 8170073320: blk-1(조문·타 명사 목적 구절
    // 과잉 제외 회귀) 6종, 합당 nb-1(목적 꼬리 6종·마커 부분문자열 절단 6종) 12종,
    // 합당 nb-2(`이 법에서`·`"모법"` 약칭 미수집) 2종을 양성·음성 대조로 고정한다.
    let mk = |arts: Value| {
        json!({"id": "REG125", "name": "시험보수규정", "kind": "대통령령", "org": "",
               "articles": arts})
    };
    let art = |code: i64, text: &str| json!({"code": code, "title": "", "text": text, "deleted": false, "paras": []});
    let later = || {
        art(
            5000,
            "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.",
        )
    };
    // (blk-1) 조문·다른 명사에 붙은 목적 구절은 그 인용의 목적 구절이 아니다 —
    // 약칭·제1조 후보를 제외하지 않는다. 뒤 조 지방 약칭이 있어도 국가공무원법.
    for text in [
        "이 영은 「국가공무원법」(이하 \"법\"이라 한다) 제5조의 목적을 달성하기 위하여 위임된 사항을 규정한다.",
        "이 영은 「국가공무원법」(이하 \"법\"이라 한다) 제1조의 취지에 따라 위임된 사항을 규정한다.",
        "이 영은 「국가공무원법」 제5조의 목적을 달성하기 위하여 위임된 사항을 규정한다.",
        "이 영은 「국가공무원법」 제1조의 취지에 따라 위임된 사항을 규정한다.",
        "이 영은 「국가공무원법」(이하 \"법\"이라 한다) 및 관계 법령의 목적을 달성하기 위하여 위임된 사항을 규정한다.",
        "이 영은 「국가공무원법」(이하 \"법\"이라 한다) 제5조의 목적을 달성하기 위하여 필요한 사항을 규정한다.",
    ] {
        for law in [
            mk(json!([art(1000, text), later()])),
            mk(json!([art(1000, text)])),
        ] {
            assert_eq!(law_ctx(&law, None, None).unwrap().fam, "국가공무원법", "{text}");
        }
    }
    // (blk-1 대조) 지연 닫힘 블록 안 중첩 블록의 목적 구절만 있고 다른 `「…」`
    // 인용이 없어도 오염으로 판정해야 한다 — 약칭 선언으로 굳히지 않는다.
    let nested_purpose_block = mk(json!([
        art(1000, "이 영은 「지방공무원법」(이하 \"법\"이라 한다 (의 목적을 달성하고)) 「국가공무원법」에서 위임된 사항을 규정한다."),
        later()
    ]));
    assert_eq!(
        law_ctx(&nested_purpose_block, None, None).unwrap().fam,
        "국가공무원법"
    );
    // INV-10 양성 대조: 인용에 직접 붙은 목적 구절은 종전대로 목적 전용 인용이다.
    for text in [
        "이 영은 「국가공무원법」(이하 \"법\"이라 한다)의 목적을 달성하기 위하여 위임된 사항을 규정한다.",
        "이 영은 「국가공무원법」의 목적을 달성하기 위하여 필요한 사항을 규정한다.",
        "이 영은 「국가공무원법」 목적을 달성하기 위하여 필요한 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "시험보수규정", "{text}");
    }
    // (합당 nb-1) 목적 꼬리 6종: `의 목적 하에`·`의 목적 아래에서`·`의 목적
    // 범위에서`·`의 취지대로`·`의 취지상`·`의 목적(달성)을`도 목적 전용 인용이다.
    for tail in [
        "의 목적 하에",
        "의 목적 아래에서",
        "의 목적 범위에서",
        "의 취지대로",
        "의 취지상",
        "의 목적(달성)을 위하여",
    ] {
        let text = format!(
            "이 영은 「지방공무원법」(이하 \"법\"이라 한다){tail} 「국가공무원법」에서 위임된 사항을 규정한다."
        );
        let law = mk(json!([art(1000, &text), later()]));
        assert_eq!(
            law_ctx(&law, None, None).unwrap().fam,
            "국가공무원법",
            "{text}"
        );
        let sole = mk(json!([art(1000, &text)]));
        assert_eq!(
            law_ctx(&sole, None, None).unwrap().fam,
            "국가공무원법",
            "{text}"
        );
        // 음성 대조: 같은 꼬리의 단독 목적 인용은 모법 확정이 아니다.
        let only =
            format!("이 영은 「지방공무원법」(이하 \"법\"이라 한다){tail} 필요한 사항을 규정한다.");
        let only_law = mk(json!([art(1000, &only)]));
        assert_eq!(
            law_ctx(&only_law, None, None).unwrap().fam,
            "시험보수규정",
            "{only}"
        );
    }
    // (합당 nb-1) 마커 부분문자열 절단 6종: 미닫힘 삽입·지연 닫힘 블록 안에서
    // 목적 구절 앞에 `적용례`·`준용례`·`이에 의하여`가 와도 목적 제외가 동작한다.
    for text in [
        "이 영은 「지방공무원법」(적용례 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(준용례 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이에 의하여 의 목적을 달성하고 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 적용례 의 목적을 달성하고 「국가공무원법」 제5조)에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 준용례 의 목적을 달성하고) 「국가공무원법」에서 위임된 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 이에 의하여 의 목적을 달성하고 「국가공무원법」 제5조)에서 위임된 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text), later()]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "국가공무원법", "{text}");
    }
    // 음성 대조: 마커 부분문자열 형태의 단독 목적 인용은 모법 확정이 아니다.
    for text in [
        "이 영은 「지방공무원법」(적용례 의 목적을 달성하고) 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 적용례 의 목적을 달성하고) 필요한 사항을 규정한다.",
        "이 영은 「지방공무원법」(이하 \"법\"이라 한다 이에 의하여 의 목적을 달성하고) 필요한 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(law_ctx(&law, None, None).unwrap().fam, "시험보수규정", "{text}");
    }
    // (합당 nb-2) `이 법에서`·`"모법"`도 법령 전체 약칭 선언으로 수집한다.
    for decl in [
        "「국가공무원법」(이하 이 법에서 \"법\"이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 \"모법\"이라 한다) 제6조에 따라 수당을 지급한다.",
    ] {
        let law = mk(json!([
            art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
            art(2000, decl),
            later()
        ]));
        assert_eq!(
            law_ctx(&law, None, None).unwrap().fam,
            "국가공무원법",
            "{decl}"
        );
        let sole = mk(json!([
            art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
            art(2000, decl)
        ]));
        assert_eq!(
            law_ctx(&sole, None, None).unwrap().fam,
            "국가공무원법",
            "{decl}"
        );
    }
    // 미닫힘 약칭 꼴도 같다.
    for text in [
        "이 영은 「국가공무원법」(이하 이 법에서 \"법\"이라 한다 에서 위임된 사항을 규정한다.",
        "이 영은 「국가공무원법」(이하 \"모법\"이라 한다 에서 위임된 사항을 규정한다.",
    ] {
        let law = mk(json!([art(1000, text)]));
        assert_eq!(
            law_ctx(&law, None, None).unwrap().fam,
            "국가공무원법",
            "{text}"
        );
    }
    // INV-10 양성 대조: `이 조에서` 한정 약칭은 종전대로 전체 약칭이 아니다.
    let scoped = mk(json!([art(
        1000,
        "이 영은 「국가공무원법」(이하 이 조에서 \"법\"이라 한다)에서 위임된 사항을 규정한다."
    )]));
    assert_eq!(law_ctx(&scoped, None, None).unwrap().fam, "시험보수규정");
}

#[test]
fn issue125_gemini_nb1_sang_boundary_and_nb2_long_law_alias_contrast() {
    // Gemini distinct 적대 리뷰(issuecomment-8171753243) 후속:
    // NB-1: `목적상`·`취지상` 접미사 `-상`과 `의 목적 상실`·`의 목적 상충`·`의 목적상실`
    //       별개/복합 명사를 붙여쓰기 + 어절·조사 경계로 분리한다 (INV-05/INV-10).
    // NB-2: 4음절 이상 약칭어는 법령·규범 접미사(`법`·`법률`·`령`·`규칙`·`규정`·`조례` 등)만
    //       수집하고 `"징계혐의자"`·`"산정방법"`·`"시정명령"` 같은 비법령 약칭은 배제한다.
    let mk = |arts: Value| {
        json!({"id": "REG125_NB", "name": "시험보수규정", "kind": "대통령령", "org": "",
               "articles": arts})
    };
    let art = |code: i64, text: &str| json!({"code": code, "title": "", "text": text, "deleted": false, "paras": []});
    let later = || {
        art(
            5000,
            "「지방공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다.",
        )
    };

    // [NB-1 음성 대조] `상`으로 시작하는 후행·복합 명사(`상실`·`상충`·`상한`·`상의무`)는
    // 목적 전용 인용이 아니므로 제1조 위임·약칭 후보를 가리지 않는다.
    for text in [
        "이 영은 「국가공무원법」(이하 \"법\"이라 한다)의 목적 상실 요건 등 위임된 사항을 규정한다.",
        "이 영은 「국가공무원법」(이하 \"법\"이라 한다)의 목적 상충 시 조정 등 위임된 사항을 규정한다.",
        "이 영은 「국가공무원법」(이하 \"법\"이라 한다)의 목적상실 요건 등 위임된 사항을 규정한다.",
        "이 영은 「국가공무원법」(이하 \"법\"이라 한다)의 취지 상충 시 해석 기준 등 위임된 사항을 규정한다.",
        "이 영은 「국가공무원법」의 목적상충 방지 등 위임된 사항을 규정한다.",
        "이 영은 「국가공무원법」(이하 \"법\"이라 한다)의 목적상의무 위반 제재 등 위임된 사항을 규정한다.",
    ] {
        for law in [
            mk(json!([art(1000, text), later()])),
            mk(json!([art(1000, text)])),
        ] {
            assert_eq!(law_ctx(&law, None, None).unwrap().fam, "국가공무원법", "{text}");
        }
    }

    // [NB-1 양성 대조] 붙여쓴 접미사 `-상`(`취지상`·`목적상`·`취지상의`·`목적상으로는`)은
    // 종전대로 목적 전용 인용으로 제외된다.
    for tail in [
        "의 취지상",
        "의 목적상",
        "의 취지상의 한계 내에서",
        "의 목적상으로는",
    ] {
        let with_deleg = format!(
            "이 영은 「지방공무원법」(이하 \"법\"이라 한다){tail} 「국가공무원법」에서 위임된 사항을 규정한다."
        );
        let law = mk(json!([art(1000, &with_deleg), later()]));
        assert_eq!(
            law_ctx(&law, None, None).unwrap().fam,
            "국가공무원법",
            "{with_deleg}"
        );
        let only_purpose =
            format!("이 영은 「지방공무원법」(이하 \"법\"이라 한다){tail} 필요한 사항을 규정한다.");
        let sole = mk(json!([art(1000, &only_purpose)]));
        assert_eq!(
            law_ctx(&sole, None, None).unwrap().fam,
            "시험보수규정",
            "{only_purpose}"
        );
    }

    // [NB-2 양성 대조] 법령 접미사로 끝나는 4음절 이상 축약 약칭(닫힘·미닫힘·이중괄호·따옴표 공백)은
    // 법령 전체 약칭 선언으로 수집한다 (P4a 해소).
    for decl in [
        "「국가공무원법」(이하 \"공무원법\"이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 \"기본법률\"이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 \"개인정보 보호법\"이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 이 법에서 \"공무원법\"이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」((이하 \"공무원법\"이라 한다)) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 \"공무원법시행령\"이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 \"시행규칙\"이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 \"보수규정\"이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 \"자치조례\"이라 한다) 제6조에 따라 수당을 지급한다.",
    ] {
        let law = mk(json!([
            art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
            art(2000, decl),
            later()
        ]));
        assert_eq!(
            law_ctx(&law, None, None).unwrap().fam,
            "국가공무원법",
            "{decl}"
        );
    }
    let unclosed_long = mk(json!([
        art(
            1000,
            "이 영은 「국가공무원법」(이하 \"공무원법\"이라 한다 에서 위임된 사항을 규정한다."
        ),
        later()
    ]));
    assert_eq!(
        law_ctx(&unclosed_long, None, None).unwrap().fam,
        "국가공무원법"
    );

    // [NB-2 음성 대조] 비법령 4음절 이상 약칭(`"징계혐의자"` P4b·`"관계행정기관"`·
    // `"산정방법"`·`"시정명령"`·`"기준연령"`)과 `이 조에서` 한정 4음절 약칭은 모법 약칭으로 수집하지 않는다.
    for non_law_decl in [
        "「지방공무원법」(이하 \"징계혐의자\"라 한다)에게 통지한다.",
        "「지방공무원법」(이하 \"관계행정기관\"이라 한다)과 협의한다.",
        "「지방공무원법」(이하 \"산정방법\"이라 한다)에 따른다.",
        "「지방공무원법」(이하 \"시정명령\"이라 한다)을 내린다.",
        "「지방공무원법」(이하 \"기준연령\"이라 한다)에 도달한 사람에게 지급한다.",
    ] {
        let sole = mk(json!([
            art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
            art(2000, non_law_decl)
        ]));
        assert_eq!(
            law_ctx(&sole, None, None).unwrap().fam,
            "시험보수규정",
            "{non_law_decl}"
        );
        let paired = mk(json!([
            art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
            art(2000, non_law_decl),
            art(
                5000,
                "「국가공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다."
            )
        ]));
        assert_eq!(
            law_ctx(&paired, None, None).unwrap().fam,
            "국가공무원법",
            "{non_law_decl}"
        );
    }
    let scoped_long = mk(json!([
        art(1000, "이 영은 「국가공무원법」(이하 이 조에서 \"공무원법\"이라 한다)에서 위임된 사항을 규정한다.")
    ]));
    assert_eq!(
        law_ctx(&scoped_long, None, None).unwrap().fam,
        "시험보수규정"
    );
}

#[test]
fn issue_22_unquoted_long_alias_and_spaced_purpose_particle_contrasts() {
    let mk = |articles: serde_json::Value| {
        json!({
            "id": "099812",
            "name": "시험보수규정",
            "kind": "대통령령",
            "articles": articles,
        })
    };
    let art =
        |code: i64, text: &str| json!({"code": code, "deleted": false, "text": text, "paras": []});
    let later = || art(3000, "제3조 보수는 법 제6조에 따라 지급한다.");

    // [NB-A 양성 대조] 따옴표 없는 3~4음절 이상 법령 접미사 약칭(`(이하 공무원법이라 한다)` 등) 수집.
    // #153 nb-1: 받침 없는 법령 접미사 어간 + `이라`(`자치조례이라`·`보수고시이라`·`보수예규이라`)도
    // 어간이 법령 접미사로 끝나면 수집한다.
    for decl in [
        "「국가공무원법」(이하 공무원법이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 기본법률이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 특별법이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 시행규칙이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 보수규정이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 자치조례라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 자치조례이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 보수고시이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 보수예규이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」(이하 이 법에서 공무원법이라 한다) 제6조에 따라 수당을 지급한다.",
        "「국가공무원법」((이하 공무원법이라 한다)) 제6조에 따라 수당을 지급한다.",
    ] {
        let law = mk(json!([
            art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
            art(2000, decl),
            later()
        ]));
        assert_eq!(
            law_ctx(&law, None, None).unwrap().fam,
            "국가공무원법",
            "{decl}"
        );
    }

    // [NB-A 음성 대조] 따옴표 없는 비법령 4음절 이상 약칭·무받침 `이` 어미 명사(`입법추이`)·
    // 따옴표 안 실제 `이` 어미(`"공무원법이"`)·`이 조에서` 한정 무따옴표 약칭은 배제한다.
    for non_law_decl in [
        "「지방공무원법」(이하 징계혐의자라 한다)에게 통지한다.",
        "「지방공무원법」(이하 관계행정기관이라 한다)과 협의한다.",
        "「지방공무원법」(이하 산정방법이라 한다)에 따른다.",
        "「지방공무원법」(이하 시정명령이라 한다)을 내린다.",
        "「지방공무원법」(이하 기준연령이라 한다)에 도달한 사람에게 지급한다.",
        "「지방공무원법」(이하 입법추이라 한다)를 분석한다.",
        "「지방공무원법」(이하 \"공무원법이\"라 한다)를 참조한다.",
    ] {
        let sole = mk(json!([
            art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
            art(2000, non_law_decl)
        ]));
        assert_eq!(
            law_ctx(&sole, None, None).unwrap().fam,
            "시험보수규정",
            "{non_law_decl}"
        );
        let paired = mk(json!([
            art(1000, "이 영은 보수에 관한 사항을 규정함을 목적으로 한다."),
            art(2000, non_law_decl),
            art(
                5000,
                "「국가공무원법」(이하 공무원법이라 한다) 제5조를 준용한다."
            )
        ]));
        assert_eq!(
            law_ctx(&paired, None, None).unwrap().fam,
            "국가공무원법",
            "{non_law_decl}"
        );
    }
    let scoped_unquoted = mk(json!([art(
        1000,
        "이 영은 「국가공무원법」(이하 이 조에서 공무원법이라 한다)에서 위임된 사항을 규정한다."
    )]));
    assert_eq!(
        law_ctx(&scoped_unquoted, None, None).unwrap().fam,
        "시험보수규정"
    );

    // [NB-B 양성 대조] 띄어 쓴 목적·취지 조사(`의 목적 을 달성…`·`의 취지 에 따라…`)는 목적 전용 인용으로 제외한다.
    // #153 nb-1 시험 공백 보강: 목록에 이미 있던 나머지 5항목(`에는`·`에서`·`에만`·`와는`·`와도`).
    // #153 nb-2: 붙여 쓴 분기가 받는 복합 조사(`에서는`·`에서도`·`에서만`·`에까지`·`을조차`·`를조차`)를
    // 띄어 쓴 꼴과 붙여 쓴 꼴 양쪽에서 같은 결과로 인정한다.
    for tail in [
        "의 목적 을 달성하기 위하여",
        "의 취지 를 살려",
        "의 취지 에 따라",
        "의 목적 에도 불구하고",
        "의 취지 와 부합하도록",
        "의 목적 에는 관계없이",
        "의 목적 에서 비롯하여",
        "의 목적 에만 국한하여",
        "의 취지 와는 달리",
        "의 목적 와도 무관하게",
        "의 목적 에서는 벗어나",
        "의 목적 에서도 벗어나",
        "의 목적 에서만 벗어나",
        "의 목적 에까지 미쳐",
        "의 목적 을조차 넘어서",
        "의 취지 를조차 넘어서",
        "의 목적에서는",
        "의 목적에서도",
        "의 목적에서만",
        "의 목적에까지",
        "의 목적을조차",
        "의 취지를조차",
    ] {
        let with_deleg = format!(
            "이 영은 「지방공무원법」(이하 \"법\"이라 한다){tail} 「국가공무원법」에서 위임된 사항을 규정한다."
        );
        let law = mk(json!([art(1000, &with_deleg), later()]));
        assert_eq!(
            law_ctx(&law, None, None).unwrap().fam,
            "국가공무원법",
            "{with_deleg}"
        );
        let only_purpose =
            format!("이 영은 「지방공무원법」(이하 \"법\"이라 한다){tail} 필요한 사항을 규정한다.");
        let sole = mk(json!([art(1000, &only_purpose)]));
        assert_eq!(
            law_ctx(&sole, None, None).unwrap().fam,
            "시험보수규정",
            "{only_purpose}"
        );
    }

    // [NB-B & #171 BLK-1 양성 대조] 붙여 쓴 단일·괄호·구두점 경계 목적·취지 조사(`을`·`를`·`에`·`와`)는
    // 목적 전용 인용으로 제외되어 뒤따르는 위임 모법(`국가공무원법`)을 정상 선택한다.
    for attached_purpose_tail in [
        "의 목적을 달성하기 위하여",
        "의 취지를 살려",
        "의 목적에 따라",
        "의 취지와 부합하도록",
        "의 목적(달성)을 위하여",
        "의 목적을, ",
    ] {
        let with_deleg = format!(
            "이 영은 「지방공무원법」(이하 \"법\"이라 한다){attached_purpose_tail} 「국가공무원법」에서 위임된 사항을 규정한다."
        );
        let law = mk(json!([art(1000, &with_deleg), later()]));
        assert_eq!(
            law_ctx(&law, None, None).unwrap().fam,
            "국가공무원법",
            "{with_deleg}"
        );
        let only_purpose = format!(
            "이 영은 「지방공무원법」(이하 \"법\"이라 한다){attached_purpose_tail} 필요한 사항을 규정한다."
        );
        let sole = mk(json!([art(1000, &only_purpose)]));
        assert_eq!(
            law_ctx(&sole, None, None).unwrap().fam,
            "시험보수규정",
            "{only_purpose}"
        );
    }

    // [NB-B & #171 BLK-1 음성 대조] 띄어 쓴 `-상`(`의 목적 상`)과 띄어 쓰거나 붙여 쓴
    // `에`/`와`/`을`/`를` 접두 일반 명사(`에너지`·`와해`·`을종`·`를종`)는 조사가 아니므로
    // 목적 인용으로 오판하지 않고, 경쟁 법령군(`국가공무원법`)이 뒤따르더라도 선행 모법(`지방공무원법`)을 유지한다.
    for non_purpose_tail in [
        "의 목적 상 필요한 사항",
        "의 목적 에너지 전환에 관한 사항",
        "의 목적 와해 방지에 관한 사항",
        "의 목적 을종 시험에 관한 사항",
        "의 취지 를종 시험에 관한 사항",
        "의 목적에너지 전환에 관한 사항",
        "의 목적와해 방지에 관한 사항",
        "의 목적을종 시험에 관한 사항",
        "의 취지를종 시험에 관한 사항",
        "의 목적(달성)을종 시험에 관한 사항",
    ] {
        let sole_txt = format!("이 영은 「지방공무원법」{non_purpose_tail}을 규정한다.");
        let paired_art1 = format!(
            "이 영은 「지방공무원법」(이하 \"법\"이라 한다){non_purpose_tail}과 「국가공무원법」에서 위임된 사항을 규정한다."
        );
        let paired_inline = mk(json!([art(1000, &paired_art1), later()]));
        assert_eq!(
            law_ctx(&paired_inline, None, None).unwrap().fam,
            "지방공무원법",
            "경쟁 법령군 인라인 대조: {paired_art1}"
        );

        let paired_later = mk(json!([
            art(1000, &sole_txt),
            art(
                5000,
                "「국가공무원법」(이하 \"법\"이라 한다) 제5조를 준용한다."
            )
        ]));
        assert_eq!(
            law_ctx(&paired_later, None, None).unwrap().fam,
            "지방공무원법",
            "경쟁 법령군 후행 조 대조: {sole_txt}"
        );

        let sole_law = mk(json!([art(1000, &sole_txt), later()]));
        assert_eq!(
            law_ctx(&sole_law, None, None).unwrap().fam,
            "지방공무원법",
            "{sole_txt}"
        );
    }
}
