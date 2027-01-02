//! #758 회귀 시험: 빈 샤드·인자·잔류 산출물·상한 등급 우선·대표 방향·검증 경계
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_klaw-norm")
}

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "klaw_norm_758_{name}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&d).unwrap();
    d
}

fn norm_rec(law: &str, name: &str, modal: &str, idx: i64, obj: &str, readings: i64) -> String {
    serde_json::json!({
        "fam": "시험법", "subj": "장관", "act": "허가", "law": law, "law_name": name,
        "art": 1000, "para": 1, "item": 0, "idx": idx, "level": 1, "role": "주체",
        "mod": modal, "conds": [], "excs": [], "qual": [], "text": "장관은 허가해야 한다.",
        "obj_raw": obj, "readings": readings, "ext": false
    })
    .to_string()
}

fn write_shards(dir: &Path, norm_lines: &[String]) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("norm-00.jsonl"),
        norm_lines
            .iter()
            .map(|l| format!("{l}\n"))
            .collect::<String>(),
    )
    .unwrap();
    for pre in ["qty", "def", "dl"] {
        fs::write(dir.join(format!("{pre}-00.jsonl")), "").unwrap();
    }
}

fn run(shards: &Path, out: &Path, extra: &[&str]) -> Output {
    Command::new(bin())
        .arg("check")
        .arg("--shards")
        .arg(shards)
        .arg("--out")
        .arg(out)
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn empty_shards_and_missing_kinds_are_zero_records() {
    let root = tmpdir("empty");
    let shards = root.join("shards");
    fs::create_dir_all(&shards).unwrap();
    let out = root.join("out");
    // #856: 매니페스트 없는 빈 디렉터리는 잘못 가리킨 입력과 구분할 수 없어
    // 0건 성공으로 통과시키지 않는다 (INV-03).
    let r = run(&shards, &out, &[]);
    assert!(
        !r.status.success(),
        "매니페스트 없는 빈 샤드 디렉터리는 성공하면 안 된다"
    );
    // 레코드 0건인 정상 견본은 생산자가 count=0 매니페스트를 남긴다. 그 경우만
    // 빈 산출물로 통과하되, 부재 종류를 통계에 남기고 경고를 찍는다.
    fs::write(
        shards.join("_manifest.jsonl"),
        "{\"_merkle_root\":\"22eb294f7de5ee12e6b32e21a3a962b11d0797c7b818bd996686e813820c9cd1\",\"count\":0,\"total_rows\":0,\"total_bytes\":0}\n",
    )
    .unwrap();
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    assert!(
        String::from_utf8_lossy(&r.stderr).contains("샤드가 하나도 없다"),
        "빈 샤드 경고가 없다: {}",
        String::from_utf8_lossy(&r.stderr)
    );
    let stats: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join("check_stats.json")).unwrap()).unwrap();
    assert_eq!(
        stats["missing_shard_kinds"],
        serde_json::json!(["norm", "qty", "def", "dl"])
    );
    assert_eq!(stats["conflicts"], 0);
    for name in [
        "conflicts.jsonl",
        "conflict_groups.jsonl",
        "resolved.jsonl",
        "quantity_conflicts.jsonl",
        "definition_conflicts.jsonl",
        "farkas_conflicts.jsonl",
    ] {
        assert_eq!(fs::read_to_string(out.join(name)).unwrap(), "", "{name}");
    }
    // 샤드 디렉터리 자체가 없으면 여전히 실패한다
    let r = run(&root.join("no-such-shards"), &root.join("out2"), &[]);
    assert!(!r.status.success(), "없는 샤드 디렉터리는 성공하면 안 된다");
    // 생산자는 레코드가 있는 종류만 파일을 만든다. dl 등이 없는 견본 입력은 정상 경로이며
    // 부재 종류는 통계에 남는다. (매니페스트 없는 수동 견본 경로)
    fs::remove_file(shards.join("_manifest.jsonl")).unwrap();
    fs::write(shards.join("norm-00.jsonl"), "").unwrap();
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let stats: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join("check_stats.json")).unwrap()).unwrap();
    assert_eq!(
        stats["missing_shard_kinds"],
        serde_json::json!(["qty", "def", "dl"])
    );
    assert_eq!(stats["farkas_conflicts"], 0);
    assert!(out.join("farkas_conflicts.jsonl").exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn overlapping_out_rejected_before_creation() {
    let root = tmpdir("overlap");
    let shards = root.join("shards");
    write_shards(&shards, &[]);
    // 입력 안의 새 하위 경로: 거부되면서 빈 디렉터리가 남으면 안 된다
    let inside = shards.join("sub");
    let r = run(&shards, &inside, &[]);
    assert!(!r.status.success());
    assert!(!inside.exists(), "거부 뒤 입력 안에 디렉터리가 남았다");
    // 입력을 품는 상위 경로도 거부
    let r = run(&shards, &root, &[]);
    assert!(!r.status.success());
    // 같은 경로도 거부
    let r = run(&shards, &shards, &[]);
    assert!(!r.status.success());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn probe_broken_input_exit2_and_closed_pipe_ok() {
    use std::io::Write;
    use std::process::Stdio;
    for sub in ["probe-qty", "probe-ratio"] {
        let mut child = Command::new(bin())
            .arg(sub)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"not json\n")
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{sub} 깨진 입력은 종료 코드 2");
    }
    // 닫힌 파이프: 읽는 쪽을 닫고 출력을 많이 만들면 패닉 없이 0 으로 끝난다
    let mut child = Command::new(bin())
        .arg("probe-qty")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let mut stdin = child.stdin.take().unwrap();
    for _ in 0..5000 {
        if stdin.write_all("\"3년 이내\"\n".as_bytes()).is_err() {
            break;
        }
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "닫힌 파이프에서 실패: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn stale_full_outputs_removed_and_args_strict() {
    let root = tmpdir("stale");
    let shards = root.join("shards");
    write_shards(&shards, &[]);
    let out = root.join("out");
    fs::create_dir_all(&out).unwrap();
    for name in ["conflicts.full.jsonl", "resolved.full.jsonl", "certs.jsonl"] {
        fs::write(out.join(name), "옛 결과\n").unwrap();
    }
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    for name in ["conflicts.full.jsonl", "resolved.full.jsonl", "certs.jsonl"] {
        assert!(!out.join(name).exists(), "{name} 잔류");
    }
    let stats: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join("check_stats.json")).unwrap()).unwrap();
    assert_eq!(stats["conflicts"], 0);
    // 인자 중복·값 자리 옵션 흡수·jobs 0
    for extra in [
        vec!["--jobs", "0"],
        vec!["--jobs", "999999"],
        vec!["--full", "--full"],
    ] {
        let r = run(&shards, &out, &extra);
        assert!(!r.status.success(), "{extra:?}");
    }
    let r = Command::new(bin())
        .args(["check", "--shards", "--out", "x"])
        .output()
        .unwrap();
    assert!(!r.status.success());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn pair_cap_prefers_grade_b() {
    let root = tmpdir("cap");
    let shards = root.join("shards");
    let mut lines = vec![norm_rec("000001", "시험법", "OBL", 1, "허가", 1)];
    for i in 0..20 {
        lines.push(norm_rec(
            "000002",
            "시험법시행령",
            "PROH",
            100 + i,
            "다른행위",
            2,
        ));
    }
    // 마지막에 B 등급 후보
    lines.push(norm_rec("000002", "시험법시행령", "PROH", 999, "허가", 1));
    write_shards(&shards, &lines);
    let out = root.join("out");
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let conf = fs::read_to_string(out.join("conflicts.jsonl")).unwrap();
    let rows: Vec<serde_json::Value> = conf
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 20);
    assert_eq!(
        rows.iter().filter(|r| r["grade"] == "B").count(),
        1,
        "B 등급이 상한에 막히면 안 된다: {conf}"
    );
    assert!(rows.iter().all(|r| r.get("pair_group").is_some()));
    let stats: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join("check_stats.json")).unwrap()).unwrap();
    assert_eq!(stats["capped_pairs"], 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn rep_direction_matches_x_y() {
    let root = tmpdir("rep");
    let shards = root.join("shards");
    // a 쪽이 법령 ID 가 큰 쪽이라 x/y 와 순서가 뒤집힌다
    let lines = vec![
        norm_rec("000002", "나법", "OBL", 1, "허가", 1),
        norm_rec("000001", "가법", "PROH", 2, "허가", 1),
    ];
    write_shards(&shards, &lines);
    let out = root.join("out");
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let groups = fs::read_to_string(out.join("conflict_groups.jsonl")).unwrap();
    let g: serde_json::Value = serde_json::from_str(groups.lines().next().unwrap()).unwrap();
    assert_eq!(g["x"]["law_id"], "000001");
    assert_eq!(g["y"]["law_id"], "000002");
    assert_eq!(
        g["rep"]["a"]["law"], "가법",
        "rep.a 는 x 쪽이어야 한다: {groups}"
    );
    assert_eq!(g["rep"]["b"]["law"], "나법");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn invalid_records_fail_even_in_single_groups() {
    let root = tmpdir("invalid");
    let shards = root.join("shards");
    let out = root.join("out");
    // 알 수 없는 mod (그룹 1건)
    write_shards(
        &shards,
        &[norm_rec("000001", "시험법", "MAYBE", 1, "허가", 1)],
    );
    assert!(!run(&shards, &out, &[]).status.success());
    // expired 문자열 "false"
    let mut rec: serde_json::Value =
        serde_json::from_str(&norm_rec("000001", "시험법", "OBL", 1, "허가", 1)).unwrap();
    rec["expired"] = serde_json::json!("false");
    write_shards(&shards, &[rec.to_string()]);
    assert!(!run(&shards, &out, &[]).status.success());
    // readings 0
    write_shards(
        &shards,
        &[norm_rec("000001", "시험법", "OBL", 1, "허가", 0)],
    );
    assert!(!run(&shards, &out, &[]).status.success());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn def_scope_key_null_and_missing_group_together_and_variants_omitted() {
    let root = tmpdir("def");
    let shards = root.join("shards");
    write_shards(&shards, &[]);
    let mk = |body: &str, scope: Option<serde_json::Value>| {
        let mut v = serde_json::json!({
            "fam": "시험법", "term": "공직자", "law": "000001", "law_name": "시험법",
            "art": 2000, "para": 1, "item": 1000, "body": body,
            "text": body, "ext": false
        });
        if let Some(s) = scope {
            v["scope_key"] = s;
        }
        v.to_string()
    };
    // scope_key 누락과 null 이 같은 그룹이라 정의 불일치가 나온다
    let lines = vec![
        mk("소속 공무원 및 무기계약직 근로자 전원을 말한다", None),
        mk(
            "선출직 정무직 위원만을 말한다",
            Some(serde_json::Value::Null),
        ),
    ];
    fs::write(
        shards.join("def-00.jsonl"),
        lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
    )
    .unwrap();
    let out = root.join("out");
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let defs = fs::read_to_string(out.join("definition_conflicts.jsonl")).unwrap();
    assert_eq!(defs.lines().count(), 1, "{defs}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dl_cycles_sharing_an_edge_both_emitted() {
    let root = tmpdir("dl");
    let shards = root.join("shards");
    write_shards(&shards, &[]);
    let mk = |from: &str, to: &str, w: i64, art: i64| {
        serde_json::json!({
            "fam": "기한시험법", "law": "000001", "law_name": "기한시험법",
            "art": art, "para": 1, "item": 0, "ext": false,
            "e_from": from, "e_to": to, "w": w, "text": "기한"
        })
        .to_string()
    };
    // 순환 1: 신청→통보(-10), 통보→신청(5). 순환 2: 신청→통보(-10) 공유, 통보→승인(1), 승인→신청(1)
    let lines = vec![
        mk("신청", "통보", -10, 1000),
        mk("통보", "신청", 5, 2000),
        mk("통보", "승인", 1, 3000),
        mk("승인", "신청", 1, 4000),
    ];
    fs::write(
        shards.join("dl-00.jsonl"),
        lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
    )
    .unwrap();
    let out = root.join("out");
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let rows = fs::read_to_string(out.join("farkas_conflicts.jsonl")).unwrap();
    assert_eq!(
        rows.lines().count(),
        2,
        "간선을 공유하는 순환 둘 다 나와야 한다: {rows}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn expired_array_and_string_forms_accepted_invalid_rejected() {
    let root = tmpdir("expired");
    let shards = root.join("shards");
    let out = root.join("out");
    // 생산자(klaw-rec expiry_of) 표기 [연, 월, 일] 배열과 문자열 표기 모두 받는다
    for (i, exp) in [
        serde_json::json!([2020, 12, 31]),
        serde_json::json!("2020-12-31"),
        serde_json::json!("20201231"),
    ]
    .iter()
    .enumerate()
    {
        let mut a: serde_json::Value =
            serde_json::from_str(&norm_rec("000001", "시험법", "OBL", 1, "허가", 1)).unwrap();
        a["expired"] = exp.clone();
        let b = norm_rec("000001", "시험법", "PROH", 2, "허가", 1);
        write_shards(&shards, &[a.to_string(), b]);
        let r = run(&shards, &out, &[]);
        assert!(
            r.status.success(),
            "{i} {exp}: {}",
            String::from_utf8_lossy(&r.stderr)
        );
        let conf = fs::read_to_string(out.join("resolved.jsonl")).unwrap();
        assert!(
            conf.contains(r#""a_expires": "2020-12-31""#)
                || conf.contains(r#""b_expires": "2020-12-31""#),
            "{i} {exp} 정규화된 기한이 해소 기록에 없다: {conf}"
        );
    }
    // 실제 날짜가 아닌 배열·길이 어긋난 배열·정수 아닌 원소는 거부한다
    for exp in [
        serde_json::json!([2020, 2, 30]),
        serde_json::json!([2020, 13, 1]),
        serde_json::json!([2020, 12]),
        serde_json::json!([2020, "12", 31]),
        serde_json::json!("2020-02-30"),
    ] {
        let mut a: serde_json::Value =
            serde_json::from_str(&norm_rec("000001", "시험법", "OBL", 1, "허가", 1)).unwrap();
        a["expired"] = exp.clone();
        write_shards(&shards, &[a.to_string()]);
        assert!(
            !run(&shards, &out, &[]).status.success(),
            "{exp} 는 거부돼야 한다"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn overlapping_out_through_symlink_parent_rejected_before_creation() {
    let root = tmpdir("overlap_link");
    let shards = root.join("shards");
    write_shards(&shards, &[]);
    fs::create_dir_all(shards.join("inner")).unwrap();
    // link -> shards/inner 이면 link/../out 의 실제 경로는 shards/out 이라 입력과 겹친다.
    // 어휘적으로 접으면 root/out 으로 보여 사전 검사를 통과하고 입력 안에 빈 디렉터리가 남는다.
    std::os::unix::fs::symlink(shards.join("inner"), root.join("link")).unwrap();
    let r = run(&shards, &root.join("link").join("..").join("out"), &[]);
    assert!(!r.status.success(), "링크 뒤 .. 겹침은 거부돼야 한다");
    assert!(
        !shards.join("out").exists(),
        "거부 뒤 입력 안에 디렉터리가 남았다"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn qty_mod_null_accepted_empty_or_non_string_rejected() {
    let root = tmpdir("qty_mod");
    let shards = root.join("shards");
    let out = root.join("out");
    write_shards(&shards, &[]);
    let mk = |art: i64, lo: i64, hi: i64, md: serde_json::Value| {
        serde_json::json!({
            "fam": "시험법", "law": "000001", "law_name": "시험법",
            "level": 1,
            "art": art, "para": 1, "item": 0, "sent": 0, "role": "main",
            "subj": "위원회의 위원", "act": "|정하다", "mod": md,
            "kind": "명", "defin": true, "anaph": false,
            "qqual": ["위원수"], "conds": [], "readings": 1, "ext": false,
            "text": "위원회의 위원은 정수로 둔다.",
            "lo": [lo, 1], "hi": [hi, 1], "lo_open": false, "hi_open": false
        })
        .to_string()
    };
    // 생산자(klaw-rec)가 ir 에 mod 가 없을 때 내는 "mod": null 수용
    let lines = vec![
        mk(1000, 5, 7, serde_json::Value::Null),
        mk(2000, 10, 12, serde_json::Value::Null),
    ];
    fs::write(
        shards.join("qty-00.jsonl"),
        lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
    )
    .unwrap();
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let qtys = fs::read_to_string(out.join("quantity_conflicts.jsonl")).unwrap();
    assert_eq!(
        qtys.lines().count(),
        1,
        "mod: null 수량 불일치가 나와야 한다: {qtys}"
    );

    // 빈 문자열이나 문자열·null 외 타입은 여전히 거부한다
    for bad in [
        serde_json::json!(""),
        serde_json::json!(123),
        serde_json::json!(false),
    ] {
        fs::write(
            shards.join("qty-00.jsonl"),
            format!("{}\n", mk(1000, 5, 7, bad.clone())),
        )
        .unwrap();
        assert!(
            !run(&shards, &out, &[]).status.success(),
            "잘못된 mod {bad} 는 거부돼야 한다"
        );
    }
    let _ = fs::remove_dir_all(&root);
}
