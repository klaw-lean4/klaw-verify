//! 이슈 #964 재현 시험: 행정규칙의 빈 머리말 호(`no: 0`, 빈 본문)를 `klaw-num` 읽기에서
//! 호가 아닌 머리말 자리로 보고 건너뛴다. 글이 있는 `no < 1000` 호는 #867 대로 거부한다.

use klaw_num::laws::Law;
use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;

fn tmpdir(tag: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("klaw-num-964-{}-{}", std::process::id(), tag));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn write(p: &std::path::Path, s: &str) {
    std::fs::write(p, s).unwrap();
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_klaw-num")
}

struct Out {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run(args: &[&str]) -> Out {
    let o = Command::new(bin()).args(args).output().unwrap();
    Out {
        code: o.status.code(),
        stdout: String::from_utf8_lossy(&o.stdout).to_string(),
        stderr: String::from_utf8_lossy(&o.stderr).to_string(),
    }
}

/// 머리말 빈 호(`no: 0`, 빈 text·subs)는 건너뛰고 나머지 호는 그대로 읽는다.
#[test]
fn issue964_empty_header_ho_is_skipped() {
    let j = json!({
        "id": "A964", "name": "사무처리규정", "kind": "훈령", "context": false,
        "articles": [{"code": 3000, "title": "사무처리", "deleted": false,
            "text": "제3조(사무처리) ① 신청서 처리 절차는 다음 각 호와 같다.",
            "paras": [{"no": 1, "text": "① 신청서 처리 절차는 다음 각 호와 같다.", "deleted": false,
                "items": [
                    {"no": 0, "text": "", "subs": []},
                    {"no": 1000, "text": "1. 신청서를 접수한다.", "subs": []},
                    {"no": 2000, "text": "2. 접수한 신청서를 검토하여 처리한다.", "subs": []}
                ]}]}],
        "annexes": []
    });
    let law = Law::from_value(&j);
    let items = &law.articles[0].paras[0].items;
    assert_eq!(
        items.len(),
        2,
        "머리말 빈 호가 항목으로 남았다: {:?}",
        items.iter().map(|i| (i.no, &i.text)).collect::<Vec<_>>()
    );
    assert_eq!(items[0].no, 1000);
    assert_eq!(items[0].text, "1. 신청서를 접수한다.");
    assert_eq!(items[1].no, 2000);
    assert!(items.iter().all(|it| it.no != 0), "no 0 호가 남았다");
}

/// 글이 있는 `no: 0` 호(본문이나 목이 있는 경우)는 #867 대로 거부한다.
#[test]
fn issue964_text_no_zero_ho_is_still_rejected() {
    let with_text = json!({
        "id": "A964", "name": "시험법", "kind": "법률", "context": false,
        "articles": [{"code": 1000, "title": "목적", "deleted": false, "text": "제1조(목적)",
            "paras": [{"no": 1, "text": "", "deleted": false,
                "items": [{"no": 0, "text": "1. 내용", "subs": []}]}]}],
        "annexes": []
    });
    assert!(
        Law::from_value(&with_text).articles[0].paras[0]
            .items
            .is_empty(),
        "본문이 있는 호 no 0 이 스킵되지 않고 적재됨"
    );
    let with_subs = json!({
        "id": "A964", "name": "시험법", "kind": "법률", "context": false,
        "articles": [{"code": 1000, "title": "목적", "deleted": false, "text": "제1조(목적)",
            "paras": [{"no": 1, "text": "", "deleted": false,
                "items": [{"no": 0, "text": "", "subs": [{"no": 1, "text": "가. 내용"}]}]}]}],
        "annexes": []
    });
    assert!(
        Law::from_value(&with_subs).articles[0].paras[0]
            .items
            .is_empty(),
        "목이 있는 호 no 0 이 스킵되지 않고 적재됨"
    );
    let negative = json!({
        "id": "A964", "name": "시험법", "kind": "법률", "context": false,
        "articles": [{"code": 1000, "title": "목적", "deleted": false, "text": "제1조(목적)",
            "paras": [{"no": 1, "text": "", "deleted": false,
                "items": [{"no": -1, "text": "", "subs": []}]}]}],
        "annexes": []
    });
    assert!(
        Law::from_value(&negative).articles[0].paras[0]
            .items
            .is_empty(),
        "음수 호 번호가 스킵되지 않고 적재됨"
    );
}

fn caps_laws(with_header: bool) -> String {
    let mut items = Vec::new();
    if with_header {
        items.push(json!({"no": 0, "text": "", "subs": []}));
    }
    items.push(json!({
        "no": 1000,
        "text": "1. 100분의 30 이하의 범위에서 대통령령으로 정하는 기준을 말한다.",
        "subs": []
    }));
    let parent = json!({
        "id": "P964", "name": "시험법", "kind": "법률", "context": false,
        "articles": [{"code": 2000, "title": "기준", "deleted": false, "text": "제2조(기준)",
            "paras": [{"no": 1, "text": "", "deleted": false, "items": items}]}],
        "annexes": []
    });
    let dec = json!({
        "id": "D964", "name": "시험법 시행령", "kind": "대통령령", "context": false,
        "articles": [{"code": 3000, "title": "기준", "deleted": false,
            "text": "제3조(기준) 법 제2조제1항제1호에서 “대통령령으로 정하는 기준”이란 100분의 40을 말한다.",
            "paras": []}],
        "annexes": []
    });
    format!("{}\n{}\n", parent, dec)
}

/// 빈 `no: 0` 호라도 첫 자리가 아니거나 삭제 표시가 있으면 머리말 자리가 아니므로 거부한다.
#[test]
fn issue964_empty_no_zero_ho_not_first_or_deleted_is_rejected() {
    let not_first = json!({
        "id": "A964", "name": "시험법", "kind": "법률", "context": false,
        "articles": [{"code": 1000, "title": "목적", "deleted": false, "text": "제1조(목적)",
            "paras": [{"no": 1, "text": "", "deleted": false,
                "items": [
                    {"no": 1000, "text": "1. 내용", "subs": []},
                    {"no": 0, "text": "", "subs": []}
                ]}]}],
        "annexes": []
    });
    let law_nf = Law::from_value(&not_first);
    assert_eq!(
        law_nf.articles[0].paras[0].items.len(),
        1,
        "첫 자리가 아닌 빈 호 no 0 이 스킵되지 않고 적재됨"
    );
    assert_eq!(law_nf.articles[0].paras[0].items[0].no, 1000);
    let deleted = json!({
        "id": "A964", "name": "시험법", "kind": "법률", "context": false,
        "articles": [{"code": 1000, "title": "목적", "deleted": false, "text": "제1조(목적)",
            "paras": [{"no": 1, "text": "", "deleted": false,
                "items": [{"no": 0, "text": "", "subs": [], "deleted": true}]}]}],
        "annexes": []
    });
    assert!(
        Law::from_value(&deleted).articles[0].paras[0]
            .items
            .is_empty(),
        "삭제 표시가 있는 빈 호 no 0 이 스킵되지 않고 적재됨"
    );
}

/// 머리말 빈 호를 건너뛰어도 `caps.jsonl`·`Caps.lean`·`fines` 출력은 머리말 호가 없는
/// 같은 법령(하위 규정 포함)의 #867 출력과 바이트까지 같다.
#[test]
fn issue964_caps_jsonl_identical_with_and_without_header_ho() {
    let d = tmpdir("caps");
    let with_p = d.join("with_header.jsonl");
    let without_p = d.join("without_header.jsonl");
    write(&with_p, &caps_laws(true));
    write(&without_p, &caps_laws(false));

    let mut outputs = Vec::new();
    for (tag, inp) in [("with", &with_p), ("without", &without_p)] {
        let out = d.join(tag);
        std::fs::create_dir_all(&out).unwrap();
        let o = run(&[
            "caps",
            "--laws",
            inp.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ]);
        assert_eq!(
            o.code,
            Some(0),
            "{tag}: caps 실패 stdout={} stderr={:?}",
            o.stdout,
            o.stderr
        );
        assert!(
            o.stdout.contains("\"pairs\": 1"),
            "{tag}: 짝이 하나가 아님: {}",
            o.stdout
        );
        let caps = std::fs::read(out.join("caps.jsonl")).unwrap();
        assert!(!caps.is_empty(), "{tag}: caps.jsonl 이 비어 있음");
        let lean = std::fs::read(out.join("lean/KLawC/Caps.lean")).unwrap();
        assert!(!lean.is_empty(), "{tag}: Caps.lean 이 비어 있음");
        let f = run(&["fines", "--laws", inp.to_str().unwrap()]);
        assert_eq!(
            f.code,
            Some(0),
            "{tag}: fines 실패 stdout={} stderr={:?}",
            f.stdout,
            f.stderr
        );
        outputs.push((caps, lean, f.stdout));
    }
    assert_eq!(
        outputs[0], outputs[1],
        "머리말 빈 호가 caps.jsonl·Caps.lean·fines 출력을 바꿈\nwith={:?}\nwithout={:?}",
        outputs[0], outputs[1]
    );
}

/// `tests/samples/sample_admrul/adm2_empty_header_ho.xml` 를 `klaw-xml` 로 읽으면
/// 머리말 빈 호(`no: 0`)가 생기고, 그 법령을 `klaw-num caps` 가 패닉 없이 처리한다.
#[test]
fn issue964_sample_admrul_with_empty_header_ho_passes_caps() {
    let sample = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/samples/sample_admrul/adm2_empty_header_ho.xml");
    let law = klaw_xml::parse_law_xml(sample.to_str().unwrap(), false, None, false)
        .unwrap_or_else(|e| panic!("견본 XML 파싱 실패: {}", e));
    let mut line = String::new();
    klaw_xml::write_law(&mut line, &law);
    let v: Value = serde_json::from_str(&line).unwrap();
    let items = v["articles"][0]["paras"][0]["items"].as_array().unwrap();
    assert_eq!(items.len(), 3, "견본에 머리말 빈 호가 없음: {}", line);
    assert_eq!(items[0]["no"], json!(0));
    assert_eq!(items[0]["text"], json!(""));
    assert_eq!(items[0]["subs"], json!([]));

    let d = tmpdir("sample");
    let laws_p = d.join("laws.jsonl");
    write(&laws_p, &format!("{}\n", line));
    let out = d.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let o = run(&[
        "caps",
        "--laws",
        laws_p.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--no-lean",
    ]);
    assert_eq!(
        o.code,
        Some(0),
        "머리말 빈 호가 있는 행정규칙 견본에서 caps 가 실패함: stdout={} stderr={:?}",
        o.stdout,
        o.stderr
    );
    assert!(
        out.join("caps.jsonl").exists(),
        "caps.jsonl 이 만들어지지 않음"
    );
}

/// 무항 조문의 의사 항(`no: 0`, 빈 본문)에 빈 머리말 호만 있으면 호를 건너뛴 뒤
/// 항이 비므로 항 자체를 건너뛴다. 처음부터 `items`가 비어 들어온 의사 항은 거부한다.
#[test]
fn issue964_pseudo_para_with_only_empty_header_ho_is_skipped() {
    let j = json!({
        "id": "A964", "name": "사무처리규정", "kind": "훈령", "context": false,
        "articles": [{"code": 3000, "title": "사무처리", "deleted": false,
            "text": "제3조(사무처리) 신청서 처리 절차는 다음 각 호와 같다.",
            "paras": [{"no": 0, "text": "", "deleted": false,
                "items": [{"no": 0, "text": "", "subs": []}]}]}],
        "annexes": []
    });
    let law = Law::from_value(&j);
    assert!(
        law.articles[0].paras.is_empty(),
        "빈 의사 항이 남았다: {:?}",
        law.articles[0].paras.len()
    );

    let originally_empty = json!({
        "id": "A964", "name": "사무처리규정", "kind": "훈령", "context": false,
        "articles": [{"code": 3000, "title": "사무처리", "deleted": false,
            "text": "제3조(사무처리)",
            "paras": [{"no": 0, "text": "", "deleted": false, "items": []}]}],
        "annexes": []
    });
    assert!(
        Law::from_value(&originally_empty).articles[0]
            .paras
            .is_empty(),
        "처음부터 빈 의사 항이 스킵되지 않고 적재됨"
    );
}
