//! `klaw-sem` 실행기 경계 시험 (#760).

use super::*;
use serde_json::json;

fn args(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "klaw_sem_760_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// #760: `opts` 가 알 수 없는 옵션을 받아들이고, 중복은 마지막이 이기며, 값 자리의 다음 옵션을 값으로 흡수했다.
#[test]
fn issue_760_option_boundaries_are_enforced() {
    let spec = run_spec();
    assert!(
        opts(&args(&["--laws", "a", "--bogus", "1"]), spec).is_err(),
        "알 수 없는 옵션은 오류여야 함"
    );
    assert!(
        opts(&args(&["--laws", "a", "--laws", "b"]), spec).is_err(),
        "중복 옵션은 오류여야 함"
    );
    assert!(
        opts(&args(&["--laws", "--ord-deleg-only", "--out", "d"]), spec).is_err(),
        "값 자리 옵션 흡수"
    );
    assert!(
        opts(&args(&["--laws"]), spec).is_err(),
        "값 없는 옵션은 오류여야 함"
    );
    assert!(
        opts(&args(&["laws", "a"]), spec).is_err(),
        "`--` 없는 인자는 오류여야 함"
    );
    let o = opts(&args(&["--laws", "a", "--ord-deleg-only"]), spec).unwrap();
    assert_eq!(o.get("laws").map(String::as_str), Some("a"));
    assert!(o.contains_key("ord-deleg-only"));
}

/// #760: `--ord-deleg-only` 는 다른 명령에서도 받아들여졌다.
#[test]
fn issue_760_ord_deleg_only_is_run_only() {
    assert!(opts(
        &args(&["--laws", "a", "--sem-dir", "s", "--ord-deleg-only"]),
        penalty_spec()
    )
    .is_err());
    assert!(opts(
        &args(&["--laws", "a", "--refs", "r", "--ord-deleg-only"]),
        chains_spec()
    )
    .is_err());
}

/// #760: `--version`+`--ksem-dir`, `--chains`+`--refs` 를 함께 주면 하나가 침묵으로 이겼다.
#[test]
fn issue_760_exclusive_options_are_rejected() {
    let both = opts(
        &args(&[
            "--laws",
            "a",
            "--out",
            "o",
            "--version",
            "v",
            "--ksem-dir",
            "k",
        ]),
        run_spec(),
    )
    .unwrap();
    assert!(
        validate_run(&both).is_err(),
        "--version 과 --ksem-dir 동시 지정은 오류여야 함"
    );
    let both2 = opts(
        &args(&[
            "--laws",
            "a",
            "--out",
            "o",
            "--version",
            "v",
            "--chains",
            "c",
            "--refs",
            "r",
        ]),
        run_spec(),
    )
    .unwrap();
    assert!(
        validate_run(&both2).is_err(),
        "--chains 와 --refs 동시 지정은 오류여야 함"
    );
    let ok = opts(
        &args(&["--laws", "a", "--out", "o", "--version", "v"]),
        run_spec(),
    )
    .unwrap();
    assert!(validate_run(&ok).is_ok());
}

/// #19: `--ord-deleg-only` 선행 반환이 함께 준 run 옵션을 침묵으로 무시했다.
/// 단독 추출은 `--laws`·`--out` 만 받고, 그 밖의 run 옵션은 전부 명시 오류여야 한다.
#[test]
fn issue_19_ord_deleg_only_rejects_other_run_options() {
    let only = opts(
        &args(&["--laws", "a", "--out", "o", "--ord-deleg-only"]),
        run_spec(),
    )
    .unwrap();
    assert!(
        validate_run(&only).is_ok(),
        "laws/out 만의 단독 추출은 허용해야 함"
    );
    // 같은 옵션들이 단독 추출 없이 오면 정상 run 조합이다(양성 대조).
    let full = opts(
        &args(&[
            "--laws",
            "a",
            "--out",
            "o",
            "--version",
            "v",
            "--refs",
            "r",
            "--jobs",
            "1",
        ]),
        run_spec(),
    )
    .unwrap();
    assert!(
        validate_run(&full).is_ok(),
        "ord-deleg-only 없는 run 조합은 허용해야 함"
    );
    // 허용 3종을 뺀 나머지는 옵션표에서 파생한다 — RUN_OPTS 에 옵션이 추가돼도 커버리지가 따라간다.
    const ALLOWED: [&str; 3] = ["laws", "out", "ord-deleg-only"];
    for name in ALLOWED {
        assert!(
            run_spec().iter().any(|(n, _)| *n == name),
            "옵션표에 --{name} 이 있어야 함"
        );
    }
    let extras: Vec<(&str, bool)> = run_spec()
        .iter()
        .filter(|(name, _)| !ALLOWED.contains(name))
        .map(|(name, takes)| (*name, *takes))
        .collect();
    assert_eq!(
        extras.len(),
        run_spec().len() - 3,
        "단독 추출 허용 3종을 뺀 나머지 전부를 검사해야 함"
    );
    for (extra, takes) in &extras {
        let flag = format!("--{extra}");
        let mut raw = vec![
            "--laws",
            "a",
            "--out",
            "o",
            "--ord-deleg-only",
            flag.as_str(),
        ];
        if *takes {
            raw.push("x");
        }
        let o = opts(&args(&raw), run_spec()).unwrap();
        let err =
            validate_run(&o).expect_err("단독 추출과 다른 run 옵션의 동시 지정은 오류여야 함");
        assert_eq!(
            err,
            format!("--ord-deleg-only 와 함께 쓸 수 없는 옵션: {flag}"),
            "단독 추출 배타 사유 접두와 실제 전달된 옵션만 정확히 밝혀야 함"
        );
    }
    // 여러 옵션이 함께 와도 오류 문구는 전달된 옵션만 옵션표 순서로 결정적이어야 한다(INV-06).
    let multi = opts(
        &args(&[
            "--laws",
            "a",
            "--out",
            "o",
            "--ord-deleg-only",
            "--refs",
            "r",
            "--version",
            "v",
        ]),
        run_spec(),
    )
    .unwrap();
    let err = validate_run(&multi).unwrap_err();
    assert_eq!(
        err, "--ord-deleg-only 와 함께 쓸 수 없는 옵션: --version, --refs",
        "전달된 옵션만 옵션표 순서로 정확히 나열해야 함"
    );
}

/// #760: `--window` 파싱 실패는 `unwrap` 패닉이고, 거대한 값은 선할당으로 이어졌다.
#[test]
fn issue_760_window_parse_and_capacity() {
    let bad = opts(&args(&["--laws", "a", "--window", "abc"]), run_spec()).unwrap();
    assert!(
        parse_window(&bad, 4).is_err(),
        "`--window abc` 는 오류여야 함"
    );
    let zero = opts(&args(&["--laws", "a", "--window", "0"]), run_spec()).unwrap();
    assert!(parse_window(&zero, 4).is_err());
    let huge = opts(
        &args(&["--laws", "a", "--window", "18446744073709551615"]),
        run_spec(),
    )
    .unwrap();
    assert!(
        parse_window(&huge, 4).is_err(),
        "64비트를 넘는 --window 는 오류여야 함"
    );
    assert!(
        batch_capacity(18446744073709551615usize.min(i64::MAX as usize)) <= 4096,
        "거대한 --window 로 선할당하면 안 됨"
    );
}

/// #760: `for_each_law` 가 `law: null` 오류 줄을 집계 없이 건너뛰었고, `articles` 가 함께 있는 감싸기 줄은 풀지 않았다.
#[test]
fn issue_760_for_each_law_reports_error_lines_and_unwraps() {
    let d = tmp_dir("laws");
    let p = d.join("laws.jsonl");
    let body = format!(
        "{}\n{}\n{}\n",
        json!({"file": "a.xml", "law": null, "err": "parse failed"}),
        json!({"file": "b.xml", "law": {"id": "000002", "name": "시험법", "kind": "법률"}, "articles": [{"code": 1000, "text": "", "paras": []}]}),
        json!({"file": "c.xml", "law": null, "err": "bad xml"})
    );
    std::fs::write(&p, body).unwrap();
    let mut ids: Vec<String> = vec![];
    let scan = for_each_law(&p.to_string_lossy(), |l| {
        ids.push(klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null)));
        true
    })
    .unwrap();
    assert_eq!(scan.errs, 2, "오류 줄을 집계해야 함: {scan:?}");
    assert_eq!(ids, vec!["000002"], "감싸기 줄을 풀이 안 함: {ids:?}");

    // 오류 줄만 있는 파일은 빈 산출물로 성공하면 안 된다.
    std::fs::write(
        &p,
        format!(
            "{}\n",
            json!({"file": "a.xml", "law": null, "err": "parse failed"})
        ),
    )
    .unwrap();
    assert!(
        for_each_law(&p.to_string_lossy(), |_| true).is_err(),
        "전건 오류는 오류여야 함"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #760: `write_ord_deleg` 가 법령별 추출 오류를 `if let Ok` 로 버렸다.
/// #816: 오류는 죽이지 않고 목록으로 돌려줘 `run` 의 법령 오류 계약에 합친다.
#[test]
fn issue_760_ord_deleg_extraction_error_is_reported() {
    let d = tmp_dir("ord");
    let p = d.join("laws.jsonl");
    // 이름이 빠진 법령은 `extract_ord_deleg_law` 가 오류를 낸다(조례 위임 추출 실패).
    std::fs::write(
        &p,
        format!(
            "{}\n",
            json!({"id": "000001", "kind": "법률", "articles": []})
        ),
    )
    .unwrap();
    let (out_file, errs) = write_ord_deleg(&p.to_string_lossy(), &d.join("out")).unwrap();
    assert_eq!(
        errs.len(),
        1,
        "조례 위임 추출 실패는 목록으로 돌아와야 함: {errs:?}"
    );
    assert_eq!(errs[0].0, "000001");
    assert!(out_file.exists(), "오류가 있어도 산출물 파일은 써야 함");
    let _ = std::fs::remove_dir_all(&d);
}

/// #816: 추출 오류가 10건을 넘어도 목록을 자르지 않는다(보고서 계수와 어긋남 방지).
#[test]
fn issue_816_ord_deleg_errors_not_truncated() {
    let d = tmp_dir("ord_many");
    let p = d.join("laws.jsonl");
    let mut body = String::new();
    for i in 0..12 {
        body.push_str(&format!(
            "{}\n",
            json!({"id": format!("BAD{i:02}"), "name": "실패법", "kind": "법률", "articles": "not_a_list"})
        ));
    }
    std::fs::write(&p, body).unwrap();
    let (_, errs) = write_ord_deleg(&p.to_string_lossy(), &d.join("out")).unwrap();
    assert_eq!(
        errs.len(),
        12,
        "추출 오류 12건이 전부 돌아와야 함: {errs:?}"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #19: `err` 와 법령이 함께 있는 감싸기 줄은 오류를 버리고 법령을 채택했다.
/// 부분 실패한 법령이 정상으로 굳지 않게 오류 줄로 세고, 전건이면 실패한다.
/// 반대로 생산자의 성공 표기(`err: null` 등 거짓 값)는 법령을 그대로 채택한다.
#[test]
fn issue_19_wrapper_err_with_law_is_not_discarded() {
    let d = tmp_dir("err_law");
    let p = d.join("laws.jsonl");
    let law = json!({"id": "000002", "name": "시험법", "kind": "법률", "articles": []});
    // 양성(오류 집계): 문자열 err + 법령 동시 존재, 비문자 truthy err 도 마찬가지.
    for err in [
        json!("부분 실패"),
        json!("   "),
        json!(true),
        json!(1),
        json!(["x"]),
        json!({"code": 1}),
        json!("false"),
    ] {
        assert!(
            klaw_rec::util::truthy(Some(&err)),
            "truthy 정렬 확인: {err}"
        );
        let body = format!(
            "{}\n{}\n",
            json!({"file": "a.xml", "law": law, "err": err}),
            json!({"file": "b.xml", "law": {"id": "000003", "name": "정상법", "kind": "법률", "articles": []}, "err": null})
        );
        std::fs::write(&p, body).unwrap();
        let mut ids: Vec<String> = vec![];
        let scan = for_each_law(&p.to_string_lossy(), |l| {
            ids.push(klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null)));
            true
        })
        .unwrap();
        assert_eq!(scan.errs, 1, "err={err} 줄은 오류로 세야 함: {scan:?}");
        assert_eq!(
            ids,
            vec!["000003"],
            "err={err} 법령을 채택하면 안 됨: {ids:?}"
        );
    }
    // `law` 키가 빠진 오류 감싸기 줄(`{"file":"a.xml","err":"..."}`)도 법령으로 오채택하지 않고 오류 줄로 센다 (#143 NB-1).
    std::fs::write(
        &p,
        format!(
            "{}\n{}\n",
            json!({"file": "a.xml", "err": "키 누락 오류"}),
            json!({"file": "b.xml", "law": {"id": "000003", "name": "정상법", "kind": "법률", "articles": []}, "err": null})
        ),
    )
    .unwrap();
    let mut ids_no_law: Vec<String> = vec![];
    let scan_no_law = for_each_law(&p.to_string_lossy(), |l| {
        ids_no_law.push(klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null)));
        true
    })
    .unwrap();
    assert_eq!(scan_no_law.errs, 1);
    assert_eq!(ids_no_law, vec!["000003"]);

    // 비객체 법령 줄(맨몸 스칼라·배열 및 감싸기 안의 비객체 `law`)은 명시 오류로 거부한다 (#143 NB-1).
    for bad_law_line in [
        "123".to_string(),
        "\"x\"".to_string(),
        "[1]".to_string(),
        "true".to_string(),
        "null".to_string(),
        json!({"file": "a.xml", "law": 123, "err": null}).to_string(),
        json!({"file": "a.xml", "law": ["x"], "err": ""}).to_string(),
    ] {
        std::fs::write(&p, format!("{bad_law_line}\n")).unwrap();
        let err = for_each_law(&p.to_string_lossy(), |_| true).unwrap_err();
        assert!(
            err.contains("법령 줄이 JSON 객체가 아닙니다"),
            "비객체 법령 줄 오류 문구 확인 ({bad_law_line}): {err}"
        );
    }

    // 전건 err+법령이면 빈 산출물로 성공하면 안 된다.
    std::fs::write(
        &p,
        format!(
            "{}\n",
            json!({"file": "a.xml", "law": law, "err": "부분 실패"})
        ),
    )
    .unwrap();
    let e = for_each_law(&p.to_string_lossy(), |_| true).unwrap_err();
    assert!(e.contains("부분 실패"), "첫 오류 사유를 남겨야 함: {e}");
    // 음성(정상 채택): 거짓 err 표기(`klaw_rec::util::truthy` 와 동일)는 오류가 아니다.
    for err in [
        json!(null),
        json!(""),
        json!(false),
        json!(0),
        json!([]),
        json!({}),
    ] {
        assert!(
            !klaw_rec::util::truthy(Some(&err)),
            "truthy 거짓 정렬 확인: {err}"
        );
        std::fs::write(
            &p,
            format!("{}\n", json!({"file": "a.xml", "law": law, "err": err})),
        )
        .unwrap();
        let mut ids: Vec<String> = vec![];
        let scan = for_each_law(&p.to_string_lossy(), |l| {
            ids.push(klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null)));
            true
        })
        .unwrap();
        assert_eq!(scan.errs, 0, "err={err} 는 오류가 아님: {scan:?}");
        assert_eq!(ids, vec!["000002"], "err={err} 법령을 채택해야 함: {ids:?}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// #19·#143: refs 비객체 줄, `src` 누락·공백 객체, 빈 문자열 `dst` 는 각 사유로 명시 거부한다.
#[test]
fn issue_19_ref_pairs_reject_non_object_and_missing_src() {
    let d = tmp_dir("refs_shape");
    let p = d.join("refs.jsonl");
    // NB-3: 비객체 줄은 `src` 누락과 구별되는 전용 진단으로 거부됨을 고정해 `!v.is_object()` 제거 변이(M3)를 사멸시킨다.
    for line in ["123", "\"x\"", "[1]", "true", "null"] {
        std::fs::write(&p, format!("{line}\n")).unwrap();
        let err = ref_pairs(&p.to_string_lossy()).unwrap_err();
        assert!(
            err.contains("줄이 JSON 객체가 아닙니다"),
            "비객체 refs 줄 진단 불일치 ({line}): {err}"
        );
    }
    for line in [
        "{}",
        "{\"dst\":\"000002\"}",
        "{\"src\":null,\"dst\":\"000002\"}",
    ] {
        std::fs::write(&p, format!("{line}\n")).unwrap();
        let err = ref_pairs(&p.to_string_lossy()).unwrap_err();
        assert!(
            err.contains("src 가 없습니다"),
            "src 누락 refs 줄 진단 불일치 ({line}): {err}"
        );
    }
    for line in [
        "{\"src\":\"\",\"dst\":\"000002\"}",
        "{\"src\":\"  \",\"dst\":\"000002\"}",
    ] {
        std::fs::write(&p, format!("{line}\n")).unwrap();
        let err = ref_pairs(&p.to_string_lossy()).unwrap_err();
        assert!(
            err.contains("src 가 비어 있습니다"),
            "빈 src refs 줄 진단 불일치 ({line}): {err}"
        );
    }
    // NB-2: 빈 문자열·공백 문자열 `dst` 가 `Some("   ")` 으로 `unknown_ref_laws` 를 오염시키지 않도록 거부한다 (`dst: null` 만 빈 인용).
    for line in [
        "{\"src\":\"000001\",\"dst\":\"\"}",
        "{\"src\":\"000001\",\"dst\":\"   \"}",
    ] {
        std::fs::write(&p, format!("{line}\n")).unwrap();
        let err = ref_pairs(&p.to_string_lossy()).unwrap_err();
        assert!(
            err.contains("dst 가 비어 있습니다"),
            "빈 문자열 dst refs 줄 진단 불일치 ({line}): {err}"
        );
    }
    // 음성: 정상 쌍과 `dst: null` 빈 인용은 그대로 허용한다.
    std::fs::write(
        &p,
        format!(
            "{}\n{}\n",
            json!({"src": "000001", "dst": "000002"}),
            json!({"src": "000003", "dst": null})
        ),
    )
    .unwrap();
    let pairs = ref_pairs(&p.to_string_lossy()).unwrap();
    assert_eq!(
        pairs,
        vec![
            (Some("000001".to_string()), Some("000002".to_string())),
            (Some("000003".to_string()), None)
        ]
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #760: refs 의 비문자 `src`/`dst` 는 `None` 으로 침묵 변환돼 간선이 사라졌다.
#[test]
fn issue_760_ref_pairs_reject_non_string_endpoints() {
    let d = tmp_dir("refs");
    let p = d.join("refs.jsonl");
    std::fs::write(&p, format!("{}\n", json!({"src": 1, "dst": "000002"}))).unwrap();
    assert!(
        ref_pairs(&p.to_string_lossy()).is_err(),
        "비문자 src 는 오류여야 함"
    );
    std::fs::write(&p, format!("{}\n", json!({"src": "000001", "dst": null}))).unwrap();
    assert!(
        ref_pairs(&p.to_string_lossy()).is_ok(),
        "dst null 은 빈 인용(허용)"
    );
    std::fs::write(&p, "{not json\n").unwrap();
    assert!(
        ref_pairs(&p.to_string_lossy()).is_err(),
        "깨진 refs 줄은 오류여야 함"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #846: 검사 뒤 refs 의 `fault`·`unverifiable`·`external` 인용은 사슬 간선에서 빠진다.
#[test]
fn issue_846_ref_pairs_honor_ref_status() {
    let d = tmp_dir("refs_status");
    let p = d.join("refs.jsonl");
    let body = [
        json!({"src": "000002", "dst": "000001", "status": "ok"}),
        json!({"src": "000003", "dst": "000001", "status": "fault"}),
        json!({"src": "000004", "dst": "000001", "status": "unverifiable"}),
        json!({"src": "000005", "dst": null, "status": "external"}),
        json!({"src": "000006", "dst": "000001"}),
    ]
    .iter()
    .map(|v| v.to_string())
    .collect::<Vec<_>>()
    .join("\n");
    std::fs::write(&p, format!("{body}\n")).unwrap();
    let pairs = ref_pairs(&p.to_string_lossy()).unwrap();
    let srcs: Vec<&str> = pairs.iter().filter_map(|(s, _)| s.as_deref()).collect();
    assert_eq!(
        srcs,
        vec!["000002", "000006"],
        "ok 와 status 없는 원시 인용만 남아야 함"
    );

    std::fs::write(
        &p,
        format!(
            "{}\n",
            json!({"src": "000002", "dst": "000001", "status": "OK"})
        ),
    )
    .unwrap();
    assert!(
        ref_pairs(&p.to_string_lossy()).is_err(),
        "알 수 없는 status 는 침묵 통과하지 않는다"
    );
    std::fs::write(
        &p,
        format!(
            "{}\n",
            json!({"src": "000002", "dst": "000001", "status": 1})
        ),
    )
    .unwrap();
    assert!(
        ref_pairs(&p.to_string_lossy()).is_err(),
        "비문자 status 는 오류여야 함"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #846: 치환쌍이 없어 전파에서 버린 준용 간선 수가 보고에 남는다.
#[test]
fn issue_846_junyong_edge_report_counts_no_subs_rows() {
    use klaw_sem::junyong::edges_reported;
    let jy = vec![
        json!({"src":"000001","src_art":1000,"src_para":0,"src_item":0,
               "dst":"000002","dst_art":1000,"dst_para":0,"dst_item":0,"subs":[]}),
        json!({"src":"000001","src_art":1000,"src_para":0,"src_item":0,
               "dst":"000002","dst_art":1000,"dst_para":0,"dst_item":0,"subs":[["갑","을"]]}),
    ];
    let byid: HashSet<String> = ["000001".to_string(), "000002".to_string()]
        .into_iter()
        .collect();
    let (edges, rep) = edges_reported(&jy, &byid).unwrap();
    assert_eq!(edges.len(), 1, "치환쌍이 있는 간선만 남는다");
    assert_eq!(rep.no_subs, 1, "치환쌍 없는 행이 보고에 세어져야 한다");
    assert_eq!((rep.outside, rep.cyclic), (0, 0));
}

/// #760: 법령 id 가 `py_str` 로 바뀌어 `1` 과 `"1"` 이 같은 법령으로 충돌했다.
#[test]
fn issue_760_duplicate_law_ids_are_rejected() {
    let d = tmp_dir("dup");
    let p = d.join("laws.jsonl");
    let body = format!(
        "{}\n{}\n",
        json!({"id": 1, "name": "가법", "kind": "법률", "articles": []}),
        json!({"id": "1", "name": "나법", "kind": "법률", "articles": []})
    );
    std::fs::write(&p, body).unwrap();
    let r = read_briefs(&p.to_string_lossy());
    assert!(
        r.is_err(),
        "중복 id 는 오류여야 함: {:?}",
        r.map(|b| b.len())
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #760: id 에 `../` 가 들어가면 sem 캐시·penalty·준용 읽기가 출력 디렉터리 밖으로 나갔다.
#[test]
fn issue_760_unsafe_law_ids_are_rejected() {
    let d = tmp_dir("escape");
    let p = d.join("laws.jsonl");
    for bad in ["../evil", "00/01", "..", ".", "a\\b", ""] {
        std::fs::write(
            &p,
            format!(
                "{}\n",
                json!({"id": bad, "name": "탈출법", "kind": "법률", "articles": []})
            ),
        )
        .unwrap();
        assert!(
            read_briefs(&p.to_string_lossy()).is_err(),
            "위험한 id 는 오류여야 함: {bad:?}"
        );
    }
    std::fs::write(
        &p,
        format!(
            "{}\n",
            json!({"id": "000001", "name": "정상법", "kind": "법률", "articles": []})
        ),
    )
    .unwrap();
    assert!(read_briefs(&p.to_string_lossy()).is_ok());
    let _ = std::fs::remove_dir_all(&d);
}

/// #760: 옵션 서명이 경로 문자열만 해시해 같은 경로의 내용 교체가 반영되지 않았다.
#[test]
fn issue_760_option_signature_tracks_file_contents() {
    let d = tmp_dir("sig");
    let lib = d.join("kiwi.lib");
    let extra = d.join("extra.jsonl");
    let model = d.join("model");
    std::fs::create_dir_all(&model).unwrap();
    std::fs::write(model.join("m.bin"), "m1").unwrap();
    std::fs::write(&lib, "v1").unwrap();
    std::fs::write(&extra, "a").unwrap();
    let o = opts(
        &args(&[
            "--laws",
            "a",
            "--out",
            "o",
            "--version",
            "v",
            "--kiwi-lib",
            &lib.to_string_lossy(),
            "--kiwi-model",
            &model.to_string_lossy(),
            "--ord-deleg",
            &extra.to_string_lossy(),
        ]),
        run_spec(),
    )
    .unwrap();
    let s1 = rec_opt_sig(&o, "v").unwrap();
    std::fs::write(&lib, "v2").unwrap();
    let s2 = rec_opt_sig(&o, "v").unwrap();
    assert_ne!(s1, s2, "--kiwi-lib 내용 교체가 서명에 반영되지 않음");
    std::fs::write(model.join("m.bin"), "m2").unwrap();
    let s3 = rec_opt_sig(&o, "v").unwrap();
    assert_ne!(s2, s3, "--kiwi-model 내용 교체가 서명에 반영되지 않음");
    std::fs::write(&extra, "b").unwrap();
    let s4 = rec_opt_sig(&o, "v").unwrap();
    assert_ne!(
        s3, s4,
        "추가 --ord-deleg 파일 내용 교체가 서명에 반영되지 않음"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #19: 서명 경계 — 없는 경로/빈 디렉터리, 빈 구간, --knp-keep 내용, version 경계가
/// 서로 다른 입력인데 같은 서명으로 접히면 낡은 레코드 캐시가 재사용된다 (INV-03).
#[test]
fn issue_19_signature_boundaries_do_not_collide() {
    let d = tmp_dir("sig19");
    let model = d.join("model");
    let sig_of = |extra: &[&str]| {
        let mut a = vec!["--laws", "a", "--out", "o", "--version", "v"];
        a.extend_from_slice(extra);
        rec_opt_sig(&opts(&args(&a), run_spec()).unwrap(), "v").unwrap()
    };
    // 없는 경로 vs 빈 디렉터리 (같은 경로 문자열)
    let missing = sig_of(&["--kiwi-model", &model.to_string_lossy()]);
    std::fs::create_dir_all(&model).unwrap();
    let empty_dir = sig_of(&["--kiwi-model", &model.to_string_lossy()]);
    assert_ne!(
        missing, empty_dir,
        "없는 모델 경로와 빈 디렉터리가 같은 서명"
    );
    // 양성: 같은 상태 재계산은 같은 서명
    assert_eq!(
        empty_dir,
        sig_of(&["--kiwi-model", &model.to_string_lossy()])
    );
    // --ord-deleg 빈 구간만 있는 값 vs 옵션 부재
    assert_ne!(
        sig_of(&[]),
        sig_of(&["--ord-deleg", ","]),
        "빈 구간 --ord-deleg 가 부재와 같은 서명"
    );
    assert_ne!(sig_of(&["--ord-deleg", ""]), sig_of(&["--ord-deleg", ","]));
    // --knp-keep 파일 내용 교체
    let keep = d.join("keep.json");
    std::fs::write(&keep, "[\"L1\"]").unwrap();
    let k1 = sig_of(&[
        "--kiwi-model",
        &model.to_string_lossy(),
        "--knp-keep",
        &keep.to_string_lossy(),
    ]);
    std::fs::write(&keep, "[\"L2\"]").unwrap();
    let k2 = sig_of(&[
        "--kiwi-model",
        &model.to_string_lossy(),
        "--knp-keep",
        &keep.to_string_lossy(),
    ]);
    assert_ne!(k1, k2, "--knp-keep 내용 교체가 서명에 반영되지 않음");
    assert_ne!(k2, empty_dir, "--knp-keep 유무가 서명에 반영되지 않음");
    // version_from_dir: 파일 경계 이동과 _ksem_fast.c 부재/빈 파일
    let ksem = d.join("ksem");
    std::fs::create_dir_all(&ksem).unwrap();
    std::fs::write(ksem.join("ksem.py"), "ab").unwrap();
    std::fs::write(ksem.join("_ksem_fast.c"), "c").unwrap();
    let v1 = klaw_sem::version_from_dir(&ksem).unwrap();
    std::fs::write(ksem.join("ksem.py"), "a").unwrap();
    std::fs::write(ksem.join("_ksem_fast.c"), "bc").unwrap();
    let v2 = klaw_sem::version_from_dir(&ksem).unwrap();
    assert_ne!(v1, v2, "ksem.py/_ksem_fast.c 경계 이동이 같은 버전");
    std::fs::remove_file(ksem.join("_ksem_fast.c")).unwrap();
    let v_absent = klaw_sem::version_from_dir(&ksem).unwrap();
    std::fs::write(ksem.join("_ksem_fast.c"), "").unwrap();
    let v_empty = klaw_sem::version_from_dir(&ksem).unwrap();
    assert_ne!(v_absent, v_empty, "_ksem_fast.c 부재와 빈 파일이 같은 버전");
    let _ = std::fs::remove_dir_all(&d);
}

/// #19 (PR #114 nb-2): 깨진 심볼릭 링크는 부재로 접지 않고 오류로 막는다.
#[cfg(unix)]
#[test]
fn issue_19_broken_symlink_is_not_absence() {
    let d = tmp_dir("sig19_broken");
    let knp = d.join("knp.json");
    let sig_of = |extra: &[&str]| {
        let mut a = vec!["--laws", "a", "--out", "o", "--version", "v"];
        a.extend_from_slice(extra);
        let o = opts(&args(&a), run_spec()).unwrap();
        rec_opt_sig(&o, "v")
    };
    // 양성: 없는 --knp 파일은 부재 서명을 낸다
    assert!(sig_of(&["--knp", &knp.to_string_lossy()]).is_ok());
    // 음성: 깨진 링크는 오류다
    std::os::unix::fs::symlink(d.join("없는대상"), &knp).unwrap();
    assert!(
        sig_of(&["--knp", &knp.to_string_lossy()]).is_err(),
        "깨진 --knp 링크가 부재로 접힘"
    );
    // _ksem_fast.c 깨진 링크도 오류다 (부재는 정상)
    let ksem = d.join("ksem");
    std::fs::create_dir_all(&ksem).unwrap();
    std::fs::write(ksem.join("ksem.py"), "x").unwrap();
    assert!(klaw_sem::version_from_dir(&ksem).is_ok());
    std::os::unix::fs::symlink(d.join("없는대상"), ksem.join("_ksem_fast.c")).unwrap();
    assert!(
        klaw_sem::version_from_dir(&ksem).is_err(),
        "깨진 _ksem_fast.c 링크가 부재로 접힘"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #19: 디렉터리 해시는 심볼릭 링크 별칭을 먼저 만난 쪽 경로로 기록해
/// `read_dir` 순서에 따라 같은 내용의 서명이 달라질 수 있었다. 별칭 이름은
/// 남기되(모델 파일 이름은 의미가 있다) 순서에는 의존하지 않아야 한다.
#[cfg(unix)]
#[test]
fn issue_19_dir_signature_is_alias_order_independent() {
    let d = tmp_dir("sig19_alias");
    let model = d.join("model");
    let sig_of = || {
        let o = opts(
            &args(&[
                "--laws",
                "a",
                "--out",
                "o",
                "--version",
                "v",
                "--kiwi-model",
                &model.to_string_lossy(),
            ]),
            run_spec(),
        )
        .unwrap();
        rec_opt_sig(&o, "v").unwrap()
    };
    // 실제 하위 디렉터리 z + 별칭 a -> z
    std::fs::create_dir_all(model.join("z")).unwrap();
    std::fs::write(model.join("z").join("m.bin"), "m1").unwrap();
    std::os::unix::fs::symlink(model.join("z"), model.join("a")).unwrap();
    let s1 = sig_of();
    assert_eq!(s1, sig_of(), "같은 상태 재계산 서명이 달라짐");
    // 생성 순서를 바꿔 같은 구조를 다시 만들면 같은 서명
    std::fs::remove_dir_all(&model).unwrap();
    std::fs::create_dir_all(model.join("z")).unwrap();
    std::os::unix::fs::symlink(model.join("z"), model.join("a")).unwrap();
    std::fs::write(model.join("z").join("m.bin"), "m1").unwrap();
    assert_eq!(s1, sig_of(), "생성 순서가 서명을 바꿈");
    // 별칭 이름 교체는 의미 변경이라 서명이 달라져야 한다
    std::fs::remove_file(model.join("a")).unwrap();
    std::os::unix::fs::symlink(model.join("z"), model.join("b")).unwrap();
    assert_ne!(s1, sig_of(), "별칭 이름 교체가 서명에 반영되지 않음");
    // 자기 참조 별칭은 순환 없이 끝나고, 유무가 서명에 반영된다
    let s2 = sig_of();
    std::os::unix::fs::symlink(&model, model.join("self")).unwrap();
    assert_ne!(s2, sig_of(), "자기 참조 별칭 유무가 서명에 반영되지 않음");
    // 빈 하위 디렉터리 유무도 반영된다
    let s3 = sig_of();
    std::fs::create_dir_all(model.join("empty")).unwrap();
    assert_ne!(s3, sig_of(), "빈 하위 디렉터리 유무가 서명에 반영되지 않음");
    // 조상 별칭(self -> 루트)과 빈 디렉터리(self/)는 다른 상태다 (PR #114 nb-1)
    let with_alias = sig_of();
    std::fs::remove_file(model.join("self")).unwrap();
    std::fs::create_dir_all(model.join("self")).unwrap();
    assert_ne!(with_alias, sig_of(), "조상 별칭과 빈 디렉터리가 같은 서명");
    let _ = std::fs::remove_dir_all(&d);
}

/// #760: 샤드 정리는 확장자 `jsonl` 소문자만 지워 `.JSONL` 잔류물이 남았다.
#[test]
fn issue_760_shard_cleanup_is_case_insensitive() {
    let d = tmp_dir("shards");
    std::fs::write(d.join("norm-01.jsonl"), "x\n").unwrap();
    std::fs::write(d.join("norm-02.JSONL"), "y\n").unwrap();
    std::fs::write(d.join(".norm-03.jsonl"), "h\n").unwrap();
    std::fs::write(d.join("..qty-00.jsonl"), "h\n").unwrap();
    std::fs::write(d.join("keep.txt"), "z\n").unwrap();
    // 무관한 *.jsonl 은 샤드가 아니므로 보존한다. 접두사 필터를 확장자만으로
    // 되돌리면(뮤턴트 M6) 이 단언이 실패해야 한다.
    std::fs::write(d.join("keep.jsonl"), "z\n").unwrap();
    std::fs::write(d.join(".keep.jsonl"), "z\n").unwrap();
    cleanup_shards(&d).unwrap();
    assert!(!d.join("norm-01.jsonl").exists());
    assert!(
        !d.join("norm-02.JSONL").exists(),
        "대문자 확장자 잔류물이 남음"
    );
    assert!(
        !d.join(".norm-03.jsonl").exists(),
        "숨김 샤드 잔류물이 남음"
    );
    assert!(
        !d.join("..qty-00.jsonl").exists(),
        "다중 점 숨김 샤드 잔류물이 남음"
    );
    assert!(d.join("keep.txt").exists());
    assert!(d.join("keep.jsonl").exists(), "무관한 jsonl 이 지워짐");
    assert!(
        d.join(".keep.jsonl").exists(),
        "무관한 숨김 jsonl 이 지워짐"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #760: `version_from_dir` 은 `_ksem_fast.c` 를 읽지 못하면 없는 것으로 보고 해시를 냈다.
#[test]
fn issue_760_version_from_dir_separates_absence_from_read_error() {
    let d = tmp_dir("ver");
    std::fs::write(d.join("ksem.py"), "# ksem").unwrap();
    assert!(
        klaw_sem::version_from_dir(&d).is_ok(),
        "_ksem_fast.c 가 없는 것은 정상"
    );
    std::fs::create_dir_all(d.join("_ksem_fast.c")).unwrap();
    assert!(
        klaw_sem::version_from_dir(&d).is_err(),
        "읽을 수 없는 _ksem_fast.c 는 오류여야 함"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #760: 법령 오류로 penalty 단계를 건너뛸 때 옛 산출물만 지우는 부분(실행 파일 없이도 검증).
#[test]
fn issue_760_clear_stale_outputs_removes_only_given_paths() {
    let d = tmp_dir("stale_unit");
    let pen = d.join("penalty.jsonl");
    let stats = d.join("penalty-stats.json");
    let keep = d.join("report.json");
    for p in [&pen, &stats, &keep] {
        std::fs::write(p, "{}").unwrap();
    }
    let o = opts(
        &args(&[
            "--laws",
            "a",
            "--out",
            "o",
            "--version",
            "v",
            "--penalty",
            &pen.to_string_lossy(),
            "--penalty-stats",
            &stats.to_string_lossy(),
            "--report",
            &keep.to_string_lossy(),
        ]),
        run_spec(),
    )
    .unwrap();
    assert_eq!(
        clear_stale_outputs(&o, &["penalty", "penalty-stats"]).unwrap(),
        2
    );
    assert!(!pen.exists());
    assert!(!stats.exists());
    assert!(keep.exists(), "이번 단계가 만든 산출물은 건드리면 안 됨");
    assert_eq!(
        clear_stale_outputs(&o, &["penalty", "penalty-stats"]).unwrap(),
        0,
        "없는 파일은 세지 않음"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #19: 낡은 penalty 산출물을 지우지 못하면 침묵으로 넘기지 않고 오류여야 한다.
/// (디렉터리가 그 자리에 있으면 `remove_file` 이 실패하고 옛 산출물이 남는다.)
#[test]
fn issue_19_clear_stale_outputs_failure_is_not_silent() {
    let d = tmp_dir("stale_fail");
    let pen = d.join("penalty.jsonl");
    std::fs::create_dir_all(&pen).unwrap();
    let o = opts(
        &args(&[
            "--laws",
            "a",
            "--out",
            "o",
            "--version",
            "v",
            "--penalty",
            &pen.to_string_lossy(),
        ]),
        run_spec(),
    )
    .unwrap();
    let err = clear_stale_outputs(&o, &["penalty"]).unwrap_err();
    assert!(
        err.contains("penalty.jsonl"),
        "실패한 경로를 밝혀야 함: {err}"
    );
    assert!(pen.is_dir(), "지우지 못한 잔류물은 그대로 드러나야 함");
    let _ = std::fs::remove_dir_all(&d);
}

/// #19: 준용을 건너뛴 실행 뒤 옛 감사 기록을 지우되, 없는 파일은 정상이고
/// 지우지 못하면 오류이며, 끊어진 심볼릭 링크 잔류물도 지워야 한다.
#[test]
fn issue_19_clear_stale_audit_boundaries() {
    let d = tmp_dir("stale_audit");
    assert_eq!(
        clear_stale_audit(&d).unwrap(),
        false,
        "없는 감사 파일은 정상"
    );
    let audit = d.join("junyong_audit.jsonl");
    std::fs::write(&audit, "{}\n").unwrap();
    assert_eq!(clear_stale_audit(&d).unwrap(), true);
    assert!(!audit.exists());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(d.join("gone.jsonl"), &audit).unwrap();
        assert!(!audit.exists(), "끊어진 링크는 exists() 가 거짓");
        assert_eq!(
            clear_stale_audit(&d).unwrap(),
            true,
            "끊어진 링크 잔류물도 지워야 함"
        );
        assert!(audit.symlink_metadata().is_err());
    }
    std::fs::create_dir_all(&audit).unwrap();
    let err = clear_stale_audit(&d).unwrap_err();
    assert!(
        err.contains("junyong_audit.jsonl"),
        "실패한 경로를 밝혀야 함: {err}"
    );
    assert!(audit.is_dir());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn test_opts_ord_deleg_only_flag() {
    let o = opts(
        &args(&[
            "--laws",
            "a.jsonl",
            "--out",
            "out_dir",
            "--ord-deleg-only",
            "--jobs",
            "4",
        ]),
        run_spec(),
    )
    .unwrap();
    assert_eq!(o.get("laws").map(String::as_str), Some("a.jsonl"));
    assert_eq!(o.get("out").map(String::as_str), Some("out_dir"));
    assert!(o.contains_key("ord-deleg-only"));
    assert_eq!(o.get("jobs").map(String::as_str), Some("4"));

    let trailing = args(&["--laws", "a.jsonl", "--out", "out_dir", "--ord-deleg-only"]);
    let o2 = opts(&trailing, run_spec()).unwrap();
    assert!(o2.contains_key("ord-deleg-only"));
}

#[test]
fn test_write_ord_deleg_empty_and_match() {
    let d = tmp_dir("ord_deleg_ok");
    let laws_p = d.join("laws.jsonl");
    let law = json!({
        "id": "000001",
        "name": "시험법",
        "kind": "법률",
        "articles": [{
            "code": 100,
            "text": "필요한 사항은 조례로 정한다.",
            "paras": []
        }]
    });
    std::fs::write(&laws_p, format!("{}\n", law)).unwrap();
    let out_dir = d.join("out");
    let (out_file, errs) = write_ord_deleg(&laws_p.to_string_lossy(), &out_dir).unwrap();
    assert!(
        errs.is_empty(),
        "정상 입력에 추출 오류가 없어야 함: {errs:?}"
    );
    assert!(out_file.exists());
    let body = std::fs::read_to_string(&out_file).unwrap();
    assert!(body.contains("시험법"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn test_worker_does_not_commit_poisoned_cache_and_heals_existing_poison() {
    let d = tmp_dir("cache_guard");
    let sem_dir = d.join("sem");
    std::fs::create_dir_all(&sem_dir).unwrap();

    // 1) articles 필드가 숫자인 불량 법령: process_rows/sem_law 실패 시 sem/<id>.jsonl 이 생성되면 안 된다.
    let bad_law = json!({
        "id": "BAD001",
        "name": "불량시험법",
        "kind": "법률",
        "sha256": "deadbeef",
        "articles": "not_a_list"
    });
    let env = Env {
        sem_dir: &sem_dir,
        version: "vtest",
        style: Style::Std,
        chains: None,
        knp: None,
        ord_deleg: None,
        rec: None,
        compute_penalty: false,
    };
    let w_bad = sem::worker(&bad_law, &env);
    assert!(w_bad.err.is_some(), "불량 법령은 오류가 반환되어야 함");
    assert!(
        !sem_dir.join("BAD001.jsonl").exists(),
        "검증 실패 법령의 캐시가 디스크에 남으면 안 됨"
    );

    // 2) 기존에 잘못 기록된 오염 캐시("ir": [[{...}]])가 있을 때 폐기 후 정상 재분석되는지 검증
    let good_law = json!({
        "id": "GOOD001",
        "name": "정상시험법",
        "kind": "법률",
        "sha256": "cafebabe",
        "effective": "20260101",
        "articles": [{
            "code": 1000,
            "title": "목적",
            "text": "제1조(목적) 시장은 계획을 수립하여야 한다.",
            "deleted": false,
            "paras": []
        }]
    });
    let sig = sem::law_input_sig(&good_law);
    let poisoned_path = sem_dir.join("GOOD001.jsonl");
    let poisoned_body = format!(
        "{}\n{}\n",
        json!({"_meta": true, "sha256": "cafebabe", "version": "vtest", "ast": sig}),
        json!({
            "law": "GOOD001",
            "art": 1000,
            "para": 0,
            "item": 0,
            "sub": 0,
            "clause": 0,
            "proviso": false,
            "ok": true,
            "readings": 1,
            "ir": [[{"mod": "ITEM", "np": "오염"}]]
        })
    );
    std::fs::write(&poisoned_path, poisoned_body).unwrap();

    let w_healed = sem::worker(&good_law, &env);
    assert!(
        w_healed.err.is_none(),
        "오염 캐시 폐기 후 재분석 성공해야 함: {:?}",
        w_healed.err
    );
    assert!(!w_healed.cached, "오염 캐시는 캐시 히트로 치면 안 됨");
    let healed_text = std::fs::read_to_string(&poisoned_path).unwrap();
    assert!(
        !healed_text.contains("[[{"),
        "재기록된 캐시에는 이중 리스트가 없어야 함: {healed_text}"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #760 리뷰: 옵션 서명이 읽을 수 없는 파일(깨진 링크)을 조용히 빼서 내용 교체가 반영되지 않았다.
#[test]
fn issue_760_option_signature_errors_on_unreadable_path() {
    let d = tmp_dir("sig_err");
    let model = d.join("model");
    std::fs::create_dir_all(&model).unwrap();
    std::os::unix::fs::symlink(d.join("없는파일"), model.join("broken")).unwrap();
    let o = opts(
        &args(&[
            "--laws",
            "a",
            "--out",
            "o",
            "--version",
            "v",
            "--kiwi-model",
            &model.to_string_lossy(),
        ]),
        run_spec(),
    )
    .unwrap();
    assert!(
        rec_opt_sig(&o, "v").is_err(),
        "읽을 수 없는 모델 파일은 서명 오류여야 함"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #760 리뷰: `run_penalty` 가 검증 전에 산출물을 절단해 중간 오류 시 부분 행이 남았다.
#[test]
fn issue_760_penalty_error_leaves_outputs_untouched() {
    let d = tmp_dir("penalty_atomic");
    let sem = d.join("sem");
    std::fs::create_dir_all(&sem).unwrap();
    // 첫 법령은 정상(빈 sem), 둘째 법령은 sem 파일이 없어 오류
    std::fs::write(sem.join("L1.jsonl"), "").unwrap();
    let rows_out = d.join("penalty.jsonl");
    let stats_out = d.join("penalty-stats.json");
    std::fs::write(&rows_out, "옛 행\n").unwrap();
    std::fs::write(&stats_out, "{\"옛\":1}").unwrap();
    let briefs = vec![
        LawBrief {
            record_id: klaw_spec::RecordId::from_bytes(b"L1"),
            id: "L1".into(),
            name: None,
            kind: None,
            context: false,
        },
        LawBrief {
            record_id: klaw_spec::RecordId::from_bytes(b"L2"),
            id: "L2".into(),
            name: None,
            kind: None,
            context: false,
        },
    ];
    let r = run_penalty(
        &briefs,
        &sem,
        8,
        Some(&rows_out.to_string_lossy()),
        Some(&stats_out.to_string_lossy()),
    );
    assert!(r.is_err(), "sem 파일 없는 법령은 오류여야 함");
    assert_eq!(
        std::fs::read_to_string(&rows_out).unwrap(),
        "옛 행\n",
        "오류 시 옛 산출물을 절단하면 안 됨"
    );
    assert_eq!(std::fs::read_to_string(&stats_out).unwrap(), "{\"옛\":1}");
    let _ = std::fs::remove_dir_all(&d);
}

/// #760 리뷰: 두 번째 rename이 실패하면 새 rows·옛 stats 조합과 임시 파일이 남았다.
#[test]
fn issue_760_penalty_second_rename_failure_rolls_back() {
    let d = tmp_dir("penalty_rename_fail");
    let sem = d.join("sem");
    std::fs::create_dir_all(&sem).unwrap();
    std::fs::write(sem.join("L1.jsonl"), "").unwrap();
    let rows_out = d.join("penalty.jsonl");
    let stats_out = d.join("penalty-stats.json");
    std::fs::write(&rows_out, "옛 행\n").unwrap();
    std::fs::create_dir_all(&stats_out).unwrap(); // rename 대상이 디렉터리라 두 번째 교체가 실패
    let briefs = vec![LawBrief {
        record_id: klaw_spec::RecordId::from_bytes(b"L1"),
        id: "L1".into(),
        name: None,
        kind: None,
        context: false,
    }];
    let r = run_penalty(
        &briefs,
        &sem,
        8,
        Some(&rows_out.to_string_lossy()),
        Some(&stats_out.to_string_lossy()),
    );
    assert!(r.is_err(), "디렉터리로의 rename은 오류여야 함");
    assert_eq!(
        std::fs::read_to_string(&rows_out).unwrap(),
        "옛 행\n",
        "먼저 바꾼 rows는 옛 내용으로 돌아와야 함"
    );
    let leftovers: Vec<_> = std::fs::read_dir(&d)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "임시 파일이 남으면 안 됨: {leftovers:?}"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #760 리뷰: 옛 내용을 읽지 못하면 교체 전에 중단해야 한다(되돌릴 수 없는 덮어쓰기 방지).
#[test]
fn issue_760_penalty_old_read_failure_aborts_before_replace() {
    let d = tmp_dir("penalty_old_read_fail");
    let sem = d.join("sem");
    std::fs::create_dir_all(&sem).unwrap();
    std::fs::write(sem.join("L1.jsonl"), "").unwrap();
    let rows_out = d.join("penalty.jsonl");
    let stats_out = d.join("penalty-stats.json");
    std::fs::write(&rows_out, "옛 행\n").unwrap();
    std::fs::create_dir_all(&stats_out).unwrap(); // 디렉터리라 옛 내용 읽기가 NotFound 아닌 오류
    let briefs = vec![LawBrief {
        record_id: klaw_spec::RecordId::from_bytes(b"L1"),
        id: "L1".into(),
        name: None,
        kind: None,
        context: false,
    }];
    let r = run_penalty(
        &briefs,
        &sem,
        8,
        Some(&rows_out.to_string_lossy()),
        Some(&stats_out.to_string_lossy()),
    );
    let err = r.expect_err("옛 내용 읽기 실패는 오류여야 함");
    assert!(
        err.contains("옛 내용 읽기 실패"),
        "교체 전 중단 사유가 드러나야 함: {err}"
    );
    assert_eq!(
        std::fs::read_to_string(&rows_out).unwrap(),
        "옛 행\n",
        "교체 전에 중단해 rows가 그대로여야 함"
    );
    let leftovers: Vec<_> = std::fs::read_dir(&d)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "임시 파일이 남으면 안 됨: {leftovers:?}"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #760 리뷰: hash_path_into가 FIFO를 fs::read로 읽어 막힐 수 있었다.
/// mkfifo가 없는 Windows에서는 시험 자체를 건너뛴다.
#[cfg(unix)]
#[test]
fn issue_760_option_signature_rejects_fifo() {
    let d = tmp_dir("sig_fifo");
    let model = d.join("model");
    std::fs::create_dir_all(&model).unwrap();
    let fifo = model.join("pipe");
    let ok = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    assert!(ok, "mkfifo 실행 실패");
    let o = opts(
        &args(&[
            "--laws",
            "a",
            "--out",
            "o",
            "--version",
            "v",
            "--kiwi-model",
            &model.to_string_lossy(),
        ]),
        run_spec(),
    )
    .unwrap();
    let r = rec_opt_sig(&o, "v");
    assert!(r.is_err(), "FIFO는 서명 오류여야 함: {r:?}");
    let _ = std::fs::remove_dir_all(&d);
}

/// #915: 샤드는 임시 디렉터리에 다 쓴 뒤에만 out/shards 로 교체되고, 완료 표식은 법령 오류가
/// 없을 때만 남는다. 부분 샤드가 완성처럼 남으면 klaw-build 증분이 다시 빌드하지 않는다.
#[test]
fn issue_915_publish_shards_is_atomic_and_marks_only_complete() {
    let d = tmp_dir("publish_shards");
    let out = d.join("out");
    let final_dir = out.join("shards");
    std::fs::create_dir_all(&final_dir).unwrap();
    std::fs::write(final_dir.join("old-00.jsonl"), "old\n").unwrap();
    let tmp = out.join(".shards.tmp.1");
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(tmp.join("law-00.jsonl"), "new\n").unwrap();
    publish_shards(&out, &final_dir, &tmp).unwrap();
    assert!(
        final_dir.join("law-00.jsonl").is_file(),
        "새 샤드가 게시돼야 한다"
    );
    assert!(
        !final_dir.join("old-00.jsonl").exists(),
        "옛 샤드는 남지 않아야 한다"
    );
    assert!(
        !final_dir.join(".complete").exists(),
        "완료 표식은 후처리·오류 검사 뒤에만 남긴다"
    );
    assert!(!tmp.exists(), "임시 디렉터리는 남지 않아야 한다");
    write_shards_complete(&final_dir, 3, 1).unwrap();
    let marker = std::fs::read_to_string(final_dir.join(".complete")).expect("완료 표식");
    let v: serde_json::Value = serde_json::from_str(&marker).unwrap();
    assert_eq!(v["laws"], json!(3));
    assert_eq!(v["files"], json!(1));

    // 법령 오류가 있는 실행은 샤드를 게시하되 완료 표식을 남기지 않는다.
    let tmp2 = out.join(".shards.tmp.2");
    std::fs::create_dir_all(&tmp2).unwrap();
    std::fs::write(tmp2.join("law-00.jsonl"), "partial\n").unwrap();
    publish_shards(&out, &final_dir, &tmp2).unwrap();
    assert!(
        !final_dir.join(".complete").exists(),
        "오류 실행의 샤드는 완료로 표시하면 안 된다"
    );
    assert!(final_dir.join("law-00.jsonl").is_file());

    // 중간에 죽어 게시하지 못한 임시 디렉터리는 기존 out/shards 를 건드리지 않는다.
    let tmp3 = out.join(".shards.tmp.3");
    std::fs::create_dir_all(&tmp3).unwrap();
    std::fs::write(tmp3.join("law-00.jsonl"), "half\n").unwrap();
    assert_eq!(
        std::fs::read_to_string(final_dir.join("law-00.jsonl")).unwrap(),
        "partial\n"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #915 리뷰 후속: out/shards 가 없고 백업만 남으면 시작부 정리가 지우지 말고 복원하고,
/// 살아 있는 다른 프로세스의 임시 디렉터리는 건드리지 않는다.
#[test]
fn issue_915_cleanup_restores_orphan_backup_and_skips_live_pid() {
    let d = tmp_dir("cleanup_leftovers");
    let out = d.join("out");
    let final_dir = out.join("shards");
    let backup = out.join(".shards.old.999999999");
    std::fs::create_dir_all(&backup).unwrap();
    std::fs::write(backup.join("law-00.jsonl"), "old\n").unwrap();
    let live_tmp = out.join(".shards.tmp.1");
    std::fs::create_dir_all(&live_tmp).unwrap();
    cleanup_shard_leftovers(&out, &final_dir);
    assert_eq!(
        std::fs::read_to_string(final_dir.join("law-00.jsonl")).unwrap(),
        "old\n",
        "고아 백업은 복원돼야 한다"
    );
    assert!(!backup.exists());
    assert!(
        live_tmp.exists(),
        "살아 있는 PID의 임시 디렉터리는 지우면 안 된다"
    );
    // final 이 있으면 죽은 PID 백업은 정리된다.
    let stale = out.join(".shards.old.999999998");
    std::fs::create_dir_all(&stale).unwrap();
    cleanup_shard_leftovers(&out, &final_dir);
    assert!(!stale.exists());
    let _ = std::fs::remove_dir_all(&d);
}
/// #904: `--jobs`·`--window` 에 상한이 없어 스레드 생성 정지·메모리 축적·곱셈 넘침이 가능했다.
#[test]
fn issue_904_jobs_and_window_have_upper_bounds() {
    let huge_jobs = opts(
        &args(&["--laws", "a", "--out", "o", "--jobs", "1025"]),
        run_spec(),
    )
    .unwrap();
    let err = threads(&huge_jobs).expect_err("--jobs 상한 초과는 오류여야 함");
    assert!(err.contains("상한"), "{err}");
    assert!(!err.contains("panicked"), "{err}");
    let ok_jobs = opts(
        &args(&["--laws", "a", "--out", "o", "--jobs", "1024"]),
        run_spec(),
    )
    .unwrap();
    assert_eq!(threads(&ok_jobs), Ok(1024));

    let huge_window = opts(
        &args(&["--laws", "a", "--out", "o", "--window", "1048577"]),
        run_spec(),
    )
    .unwrap();
    let err = parse_window(&huge_window, 4).expect_err("--window 상한 초과는 오류여야 함");
    assert!(err.contains("상한"), "{err}");
    let ok_window = opts(
        &args(&["--laws", "a", "--out", "o", "--window", "1048576"]),
        run_spec(),
    )
    .unwrap();
    assert_eq!(parse_window(&ok_window, 4), Ok(1048576));
}

/// #911: 색인이 맞고 파일이 있어도 내용이 다른 입력의 레코드면 캐시 히트로 보면 안 된다.
#[test]
fn issue_911_rec_hit_verifies_record_file_contents() {
    let d = tmp_dir("rec_hit_content");
    let rec_dir = d.join("_rec");
    let sem_dir = d.join("sem");
    std::fs::create_dir_all(&rec_dir).unwrap();
    std::fs::create_dir_all(&sem_dir).unwrap();
    // 실제 산출물과 같이 첫 줄 `_meta`(단일 축 version)를 둔다. 손상·메타 부재 파일은 이제
    // 기본 표 호환으로 보지 않으므로(아래 Round 6 B-B1) 기준선은 정상 메타 파일로 둔다.
    std::fs::write(
        sem_dir.join("L1.jsonl"),
        "{\"_meta\":true,\"version\":\"ver\"}\n",
    )
    .unwrap();
    let ver: klaw_rec::recpkl::P = klaw_rec::recpkl::P::Str("ver".into());
    let sha: klaw_rec::recpkl::P = klaw_rec::recpkl::P::Str("sha-current".into());
    let cs: klaw_rec::recpkl::P = klaw_rec::recpkl::P::Str("ctx".into());
    let sig: klaw_rec::recpkl::P = klaw_rec::recpkl::P::Str("sig".into());
    let mut idx = klaw_rec::recpkl::Index {
        ver: ver.clone(),
        map: Default::default(),
    };
    idx.map.insert(
        "L1".into(),
        klaw_rec::recpkl::P::Tuple(vec![sha.clone(), cs.clone(), sig.clone()]),
    );
    assert!(
        !rec_hit(false, &idx, &rec_dir, &sem_dir, "L1", &ver, &sha, &cs, &sig),
        "파일이 없으면 히트가 아니다"
    );
    // 다른 sha 의 레코드 파일이 놓여 있다
    let stale = klaw_rec::recpkl::P::Tuple(vec![
        ver.clone(),
        klaw_rec::recpkl::P::Str("sha-other".into()),
        cs.clone(),
        klaw_rec::recpkl::P::Tuple(vec![]),
        klaw_rec::recpkl::P::Tuple(vec![]),
    ]);
    std::fs::write(
        klaw_rec::recpkl::rec_path(&rec_dir, "L1"),
        klaw_rec::recpkl::dumps(&stale),
    )
    .unwrap();
    assert!(
        !rec_hit(false, &idx, &rec_dir, &sem_dir, "L1", &ver, &sha, &cs, &sig),
        "sha 가 다른 레코드 파일을 히트로 읽었다"
    );
    // sha·cs 는 같지만 ver 가 다른 레코드 파일도 미스여야 한다(read_rec 와 조건 일치)
    let wrong_ver = klaw_rec::recpkl::P::Tuple(vec![
        klaw_rec::recpkl::P::Str("other-ver".into()),
        sha.clone(),
        cs.clone(),
        klaw_rec::recpkl::P::Tuple(vec![]),
        klaw_rec::recpkl::P::Tuple(vec![]),
    ]);
    std::fs::write(
        klaw_rec::recpkl::rec_path(&rec_dir, "L1"),
        klaw_rec::recpkl::dumps(&wrong_ver),
    )
    .unwrap();
    assert!(
        !rec_hit(false, &idx, &rec_dir, &sem_dir, "L1", &ver, &sha, &cs, &sig),
        "ver 가 다른 레코드 파일을 히트로 읽었다"
    );
    let good = klaw_rec::recpkl::P::Tuple(vec![
        ver.clone(),
        sha.clone(),
        cs.clone(),
        klaw_rec::recpkl::P::Tuple(vec![]),
        klaw_rec::recpkl::P::Tuple(vec![]),
    ]);
    std::fs::write(
        klaw_rec::recpkl::rec_path(&rec_dir, "L1"),
        klaw_rec::recpkl::dumps(&good),
    )
    .unwrap();
    assert!(rec_hit(
        false, &idx, &rec_dir, &sem_dir, "L1", &ver, &sha, &cs, &sig
    ));
    // #54 Round 4 B-B1 / B-B2: 비바인딩 커스텀 표 마커(일반 파일 및 깨진 심볼릭 링크)가 있으면 rec_hit 는 반드시 미스여야 함
    let marker_p = sem_dir.join("_unbound_tbl_L1.marker");
    std::fs::write(&marker_p, b"1").unwrap();
    assert!(
        !rec_hit(false, &idx, &rec_dir, &sem_dir, "L1", &ver, &sha, &cs, &sig),
        "비바인딩 커스텀 표 마커 존재 시 rec_hit 는 반드시 false 여야 함"
    );
    std::fs::remove_file(&marker_p).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(sem_dir.join("nonexistent_target"), &marker_p).unwrap();
        assert!(
            !rec_hit(false, &idx, &rec_dir, &sem_dir, "L1", &ver, &sha, &cs, &sig),
            "깨진 심볼릭 링크 마커 존재 시에도 symlink_metadata 기준으로 rec_hit 는 false 여야 함"
        );
        std::fs::remove_file(&marker_p).unwrap();
    }
    assert!(rec_hit(
        false, &idx, &rec_dir, &sem_dir, "L1", &ver, &sha, &cs, &sig
    ));
    // #54 Round 4/5 A-B1 / A-B2 / B-B1:
    // 심볼릭 rules_ver 가 기록된 sem/<lid>.jsonl 은 스냅샷이 부재(삭제)이거나 다른 커스텀 표에 바인딩돼 있으면 rec_hit 가 반드시 false 여야 하며,
    // 활성 기본 표(kterm::TABLE) 원문과 일치하는 스냅샷이 존재할 때만 rec_hit 가 true 여야 함.
    std::fs::write(
        sem_dir.join("L1.jsonl"),
        "{\"_meta\":true,\"version\":\"test::prv_custom\"}\n",
    )
    .unwrap();
    assert!(
        !rec_hit(false, &idx, &rec_dir, &sem_dir, "L1", &ver, &sha, &cs, &sig),
        "심볼릭 rules_ver 스냅샷이 부재/삭제된 상태에서 기존 sem 파일이 있으면 rec_hit 는 false 여야 함 (Round 5 B-B1)"
    );
    if let Some(active_kb_bytes) = ksem_front::kterm::active_rules_bytes() {
        if let Ok(active_kb_str) = std::str::from_utf8(&active_kb_bytes) {
            let snap_p =
                sem::persist_rules_snapshot(&sem_dir, "prv_custom", None, Some(active_kb_str))
                    .unwrap();
            std::fs::write(
                sem_dir.join("L1.jsonl"),
                "{\"_meta\":true,\"version\":\"test::prv_custom\"}\n",
            )
            .unwrap();
            std::fs::write(
                klaw_rec::recpkl::rec_path(&rec_dir, "L1"),
                klaw_rec::recpkl::dumps(&good),
            )
            .unwrap();
            assert!(
                rec_hit(false, &idx, &rec_dir, &sem_dir, "L1", &ver, &sha, &cs, &sig),
                "활성 기본 표 스냅샷에 바인딩된 경우에는 rec_hit 가 true 여야 함"
            );
            std::fs::remove_file(&snap_p).unwrap();
            assert!(
                !rec_hit(false, &idx, &rec_dir, &sem_dir, "L1", &ver, &sha, &cs, &sig),
                "스냅샷 삭제 직후 rec_hit 는 반드시 false(과잉 무효화)로 떨어져야 함 (Round 5 B-B1)"
            );
        }
    }
    sem::persist_rules_snapshot(
        &sem_dir,
        "prv_custom",
        None,
        Some(r#"{"version":1,"nouns":[],"substitutions":[{"find":"쪼개거나","to":"명칭"}]}"#),
    )
    .unwrap();
    std::fs::write(
        sem_dir.join("L1.jsonl"),
        "{\"_meta\":true,\"version\":\"test::prv_custom\"}\n",
    )
    .unwrap();
    std::fs::write(
        klaw_rec::recpkl::rec_path(&rec_dir, "L1"),
        klaw_rec::recpkl::dumps(&good),
    )
    .unwrap();
    assert!(
        !rec_hit(false, &idx, &rec_dir, &sem_dir, "L1", &ver, &sha, &cs, &sig),
        "커스텀 표 스냅샷에 바인딩된 sem 파일에 대해 기본 표 CLI rec_hit 가 true 이면 안 됨 (A-B1/B-B1)"
    );
    // #54 Round 6 B-B1: 스냅샷 삭제 + 법령 sem 파일 첫 줄 메타 손상이 겹치면 읽기 전용 격리가
    // 열려 오염 산출물이 기본 표 히트로 재사용됐다. 파싱 불가 메타도 산출물 증거로 세고,
    // `sem_file_matches_default_table` 는 메타 파싱 불가 파일을 미스(false)로 떨어뜨려야 한다.
    let snap_p = sem::rules_snapshot_path(&sem_dir, "prv_custom").unwrap();
    assert!(snap_p.is_file(), "prv_custom 스냅샷 파일이 있어야 함");
    std::fs::remove_file(&snap_p).unwrap();
    std::fs::write(sem_dir.join("L1.jsonl"), "{\"_meta\":true,\"version\":\n").unwrap();
    assert!(
        !sem::sem_file_matches_default_table(&sem_dir, "L1"),
        "손상 메타 sem 파일을 기본 표 호환으로 판정하면 안 됨 (Round 6 B-B1)"
    );
    assert!(
        !sem::default_table_matches_version(&sem_dir, "test::prv_custom"),
        "스냅샷 삭제 + 손상 메타에서 읽기 전용 기본 표 호환 판정은 false 여야 함 (Round 6 B-B1)"
    );
    assert!(
        !rec_hit(false, &idx, &rec_dir, &sem_dir, "L1", &ver, &sha, &cs, &sig),
        "스냅샷 삭제 + 손상 메타에서 rec_hit 는 반드시 false 여야 함 (Round 6 B-B1)"
    );
    // 양성 대조: 산출물·스냅샷이 아예 없는 새 디렉터리는 종전대로 기본 표 호환(true)이다.
    let fresh_dir = d.join("fresh_sem_for_contrast");
    std::fs::create_dir_all(&fresh_dir).unwrap();
    assert!(
        sem::default_table_matches_version(&fresh_dir, "test::prv_custom"),
        "미사용 디렉터리(스냅샷·산출물 부재)는 기본 표 호환(양성 대조)이어야 함"
    );
    let _ = std::fs::remove_dir_all(&d);
}
/// #36 INV-10 대조 시험:
/// 1) 양성(0-Diff): 워커 선계산(`compute_penalty: true`) 경로의 rows·stats 바이트 산출물이 기존 디스크
///    `run_penalty`(`precomputed: None`) 산출물과 바이트 단위로 완전히 일치해야 한다.
/// 2) 음성(재열람 0회 증명 + rec 캐시 히트 폴백): 선계산된 법령 `L1` 의 `sem/L1.jsonl` 을 디스크에서 지워도
///    `run_penalty_with_cache` 가 디스크를 다시 열지 않아 성공하며, 선계산 맵에서 빠진 `L2`(rec 히트 시나리오)는
///    디스크 폴백으로 동일 바이트를 복원한다.
#[test]
fn inv10_run_penalty_with_cache_byte_identical_and_zero_reopen_for_precomputed() {
    let d = tmp_dir("inv10_penalty_cache");
    let sem_dir = d.join("sem");
    std::fs::create_dir_all(&sem_dir).unwrap();

    let law1 = json!({
        "id": "L1",
        "sha256": "sha_l1",
        "name": "안전관리법",
        "kind": "법률",
        "articles": [
            {"code": 1000, "text": "제1조(목적) 이 법은 안전관리에 관한 사항을 규정함을 목적으로 한다.", "paras": []},
            {"code": 2000, "text": "제2조(벌칙) 제1조를 위반한 자는 1년 이하의 징역에 처한다.", "paras": []}
        ]
    });
    let law2 = json!({
        "id": "L2",
        "sha256": "sha_l2",
        "name": "질서유지법",
        "kind": "법률",
        "articles": [
            {"code": 1000, "text": "제1조(목적) 이 법은 질서유지에 관한 사항을 규정함을 목적으로 한다.", "paras": []},
            {"code": 2000, "text": "제2조(벌칙) 제1조를 위반한 자는 2년 이하의 징역에 처한다.", "paras": []}
        ]
    });
    let env = Env {
        sem_dir: &sem_dir,
        version: "inv10-v1",
        style: Style::Std,
        chains: None,
        knp: None,
        ord_deleg: None,
        rec: None,
        compute_penalty: true,
    };
    let w1 = sem::worker(&law1, &env);
    let w2 = sem::worker(&law2, &env);
    assert!(w1.err.is_none() && w2.err.is_none());

    let briefs = vec![brief(&law1), brief(&law2)];
    let disk_rows_p = d.join("disk_rows.jsonl");
    let disk_stats_p = d.join("disk_stats.json");
    let (n_disk, st_disk) = run_penalty(
        &briefs,
        &sem_dir,
        1,
        Some(&disk_rows_p.to_string_lossy()),
        Some(&disk_stats_p.to_string_lossy()),
    )
    .expect("disk run_penalty");
    assert!(
        n_disk >= 2,
        "비공허(INV-03): 두 법령 모두 후보 행이 생성돼야 함 (n={n_disk})"
    );

    // L1 은 선계산 맵에 넣고 디스크 `sem/L1.jsonl` 을 삭제해 디스크 재열람이 0회임을 증명하고,
    // L2 는 rec 캐시 히트처럼 선계산 맵을 비워 디스크 폴백과의 혼합 결정론을 함께 검증한다.
    let mut pre = HashMap::new();
    pre.insert("L1".to_string(), w1.penalty.expect("L1 precomputed"));
    std::fs::remove_file(sem_dir.join("L1.jsonl")).unwrap();

    let pre_rows_p = d.join("pre_rows.jsonl");
    let pre_stats_p = d.join("pre_stats.json");
    let (n_pre, st_pre) = run_penalty_with_cache(
        &briefs,
        &sem_dir,
        1,
        Some(&pre_rows_p.to_string_lossy()),
        Some(&pre_stats_p.to_string_lossy()),
        Some(pre),
    )
    .expect("precomputed run_penalty_with_cache");

    assert_eq!(n_pre, n_disk);
    assert_eq!(st_pre, st_disk);
    assert_eq!(
        std::fs::read(&pre_rows_p).unwrap(),
        std::fs::read(&disk_rows_p).unwrap()
    );
    assert_eq!(
        std::fs::read(&pre_stats_p).unwrap(),
        std::fs::read(&disk_stats_p).unwrap()
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// 배치는 순서와 개수를 보존하고 두 상한을 지키며, 상한보다 큰 법령도 빠뜨리지 않는다 (INV-02, #66).
#[test]
fn batches_by_bytes_keeps_every_item_within_both_limits() {
    let sizes = [10usize, 10, 10, 50, 1, 1, 1, 1, 1, 30, 25];
    let got = batches_by_bytes(&sizes, 4, 40, |&b| b);
    let want: [&[usize]; 5] = [&[10, 10, 10], &[50], &[1, 1, 1, 1], &[1, 30], &[25]];
    assert_eq!(got, want);
    assert_eq!(got.concat(), sizes);
    assert!(batches_by_bytes(&[] as &[usize], 4, 40, |&b| b).is_empty());
    // 개수 상한 1 은 예전 `--window 1` 처럼 하나씩 처리한다.
    assert_eq!(
        batches_by_bytes(&sizes, 1, usize::MAX, |&b| b).len(),
        sizes.len()
    );
}

/// #19 잔여: `context: "false"` 가 truthy 로 읽혀 일반 법령이 문맥 법령으로 접혔다.
#[test]
fn issue_19_context_false_spellings_are_not_context() {
    for v in ["false", "False", " false ", "0", "no"] {
        assert!(
            !is_ctx(&json!({"context": v})),
            "context={v:?} 는 문맥이 아니어야 함"
        );
    }
    // 양성 대조
    assert!(is_ctx(&json!({"context": true})));
    assert!(is_ctx(&json!({"context": "true"})));
    assert!(!is_ctx(&json!({})));
    assert!(!is_ctx(&json!({"context": false})));
}

/// #19 후속: GPU 프리웜 수집(`collect_cleaned_units_for_gpu`)은 미래 항·호·목과
/// 그 하위 단위를 제외하고 현행 형제(`future: "false"` 포함)만 모아야 한다.
#[test]
fn issue_19_gpu_prewarm_skips_future_subunits_and_keeps_current_siblings() {
    let mut law = json!({
        "id": "G19",
        "articles": [{
            "code": 1000,
            "text": "제1조(목적) 시장은 기본계획을 수립하여야 한다.",
            "paras": [
                {
                    "no": 1,
                    "text": "시장은 정기계획을 수립하여야 한다.",
                    "items": [
                        {"no": 1, "text": "1. 현행 일호 점검", "subs": []},
                        {
                            "no": 2,
                            "future": true,
                            "text": "2. 미래 이호 점검",
                            "subs": [{"no": 1, "text": "가. 미래 호의 현행 목 점검"}]
                        },
                        {
                            "no": 3,
                            "text": "3. 현행 삼호 점검",
                            "subs": [
                                {"no": 1, "future": "true", "text": "가. 미래 일목 점검"},
                                {"no": 2, "future": "false", "text": "나. 현행 이목 점검"}
                            ]
                        }
                    ]
                },
                {
                    "no": 2,
                    "future": true,
                    "text": "시장은 미래항 계획을 수립하여야 한다.",
                    "items": [{"no": 1, "text": "1. 미래 항의 호 점검", "subs": []}]
                },
                {
                    "no": 3,
                    "future": "false",
                    "text": "시장은 시행중 계획을 수립하여야 한다.",
                    "items": []
                }
            ]
        }]
    });
    let mut texts = Vec::new();
    let mut items = Vec::new();
    collect_cleaned_units_for_gpu(&law, &mut texts, &mut items);

    assert_eq!(
        texts,
        vec![
            ksem_front::clean("제1조(목적) 시장은 기본계획을 수립하여야 한다.", true),
            ksem_front::clean("시장은 정기계획을 수립하여야 한다.", false),
            ksem_front::clean("시장은 시행중 계획을 수립하여야 한다.", false),
        ]
    );
    assert_eq!(
        items,
        vec![
            ksem_front::clean("1. 현행 일호 점검", false),
            ksem_front::clean("3. 현행 삼호 점검", false),
            ksem_front::clean("나. 현행 이목 점검", false),
        ]
    );

    // 양성 대조: 세 미래 단위의 future를 거짓으로 전환하면 모두 프리웜에 수집된다.
    law["articles"][0]["paras"][0]["items"][1]["future"] = json!(false);
    law["articles"][0]["paras"][0]["items"][2]["subs"][0]["future"] = json!(false);
    law["articles"][0]["paras"][1]["future"] = json!(false);
    let mut all_texts = Vec::new();
    let mut all_items = Vec::new();
    collect_cleaned_units_for_gpu(&law, &mut all_texts, &mut all_items);
    assert_eq!(all_texts.len(), 4);
    assert_eq!(all_items.len(), 7);
}

/// #19 후속(NB-1, M-H): `collect_cleaned_units_for_gpu` 의 조 단위 `art_future` 가드.
/// 조 단위 `future: true` 조문은 본문·항·호가 모두 프리웜에서 빠지고, 거짓 표기
/// (`"false"`·`"no"`) 현행 조문은 그대로 수집돼야 한다.
#[test]
fn issue_19_gpu_prewarm_skips_article_level_future_and_keeps_current() {
    let mut law = json!({
        "id": "G19A",
        "articles": [
            {
                "code": 1000,
                "future": true,
                "text": "제1조(목적) 미래 시행 조문 본문",
                "paras": [{"no": 1, "text": "미래 시행 조문의 항 본문", "items": [
                    {"no": 1, "text": "1. 미래 시행 조문의 호", "subs": []}
                ]}]
            },
            {
                "code": 2000,
                "text": "제2조(목적) 현행 조문 본문",
                "paras": [{"no": 1, "text": "현행 조문의 항 본문", "items": []}]
            },
            {
                "code": 3000,
                "future": "false",
                "text": "제3조(목적) 거짓 표기 현행 조문 본문",
                "paras": [{"no": 1, "future": "no", "text": "거짓 표기 현행 항 본문", "items": []}]
            }
        ]
    });
    let mut texts = Vec::new();
    let mut items = Vec::new();
    collect_cleaned_units_for_gpu(&law, &mut texts, &mut items);
    assert_eq!(
        texts,
        vec![
            ksem_front::clean("제2조(목적) 현행 조문 본문", true),
            ksem_front::clean("현행 조문의 항 본문", false),
            ksem_front::clean("제3조(목적) 거짓 표기 현행 조문 본문", true),
            ksem_front::clean("거짓 표기 현행 항 본문", false),
        ],
        "조 단위 future: true 조문은 본문·항 모두 프리웜에서 빠져야 함"
    );
    assert!(
        items.is_empty(),
        "조 단위 future: true 조문의 호는 프리웜에 수집되면 안 됨: {items:?}"
    );

    // 양성 대조: 조 단위 future 를 거짓으로 전환하면 본문·항·호가 모두 수집된다.
    law["articles"][0]["future"] = json!(false);
    let mut all_texts = Vec::new();
    let mut all_items = Vec::new();
    collect_cleaned_units_for_gpu(&law, &mut all_texts, &mut all_items);
    assert_eq!(
        all_texts.len(),
        6,
        "조 단위 future 해제 시 본문 4 + 미래 조문 본문·항 2"
    );
    assert_eq!(
        all_items,
        vec![ksem_front::clean("1. 미래 시행 조문의 호", false)],
        "조 단위 future 해제 시 미래 조문의 호가 수집돼야 함"
    );
}
