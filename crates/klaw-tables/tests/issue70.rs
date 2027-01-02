//! 이슈 #70 시험: `kdeleg` 위임 대조의 두 핫스팟(H2 증인 검색 O(m²)·H1 범위 전개 `Vec::contains` O(m²)) 고정.
//!
//! 양성(증인 선택 규칙과 범위 전개·순서·중복 제거가 기존과 동치), 음성(일치 다수·조문 범위 상한 초과
//! 통계 `articleRangeCapped`), 기존 문구별 스캔 경로와 Aho-Corasick 일괄 스캔 경로의 출력 동치,
//! 그리고 입력 2배에 대한 선형 시간(비율 상한) 회귀를 `klaw-tables deleg` 실행 결과로 고정한다.

use serde_json::Value;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

const BIN: &str = env!("CARGO_BIN_EXE_klaw-tables");
static SEQ: AtomicUsize = AtomicUsize::new(0);

/// 시험마다 따로 쓰는 임시 디렉터리. 끝나면 지운다.
struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        let p = std::env::temp_dir().join(format!(
            "klaw-tables-70-{}-{}-{tag}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).expect("임시 디렉터리");
        Dir(p)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn s(&self, name: &str) -> String {
        self.path(name).to_string_lossy().into_owned()
    }
    fn write(&self, name: &str, body: &str) -> String {
        let p = self.path(name);
        fs::write(&p, body).expect("시험 입력 쓰기");
        p.to_string_lossy().into_owned()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// `klaw-tables deleg --laws … --out … --no-lean` 을 돌리고 (요약 줄, deleg.jsonl 행들, 표준오류)를 돌려준다.
fn deleg(dir: &Dir, laws: &str, out_name: &str) -> (String, Vec<Value>, String) {
    let out = dir.s(out_name);
    let o = Command::new(BIN)
        .args(["deleg", "--laws", laws, "--out", &out, "--no-lean"])
        .stdin(Stdio::null())
        .output()
        .expect("klaw-tables deleg 실행");
    let e = err(&o);
    assert_ne!(o.status.code(), Some(101), "패닉으로 끝났다: {e}");
    assert!(
        o.status.success(),
        "deleg 실패: status={:?} stderr={e}",
        o.status
    );
    let s = String::from_utf8_lossy(&o.stdout);
    let line = s.lines().last().unwrap_or("").trim().to_string();
    let j: Value = serde_json::from_str(&line)
        .unwrap_or_else(|er| panic!("표준 출력이 JSON 한 줄이 아님: {er}: {s}"));
    let line = j["line"].as_str().expect("line 필드").to_string();
    let body = fs::read_to_string(PathBuf::from(&out).join("deleg.jsonl")).expect("deleg.jsonl");
    let rows = body
        .lines()
        .map(|l| serde_json::from_str(l).expect("deleg.jsonl JSON"))
        .collect();
    (line, rows, e)
}

// ---------------------------------------------------------------- 증인 선택 규칙 (H2) 공통 입력

/// 시험용 위임 문구 i. 공백을 넣어 두어 `ns` 정규화가 실제처럼 일어나게 한다.
fn wphrase(i: usize) -> String {
    format!("대통령령으로 정하는 토큰{i} 기준")
}

/// 위임 문구 i 가 인용할 자식 조문 번호(1..=12)와, 문구를 배치할 대조 조문 번호들.
fn wplan(i: usize) -> (usize, usize, usize, usize) {
    let c = (i % 12) + 1;
    let k0 = (c % 12) + 1;
    let k1 = ((c + 1) % 12) + 1;
    let k2 = ((c + 2) % 12) + 1;
    (c, k0, k1, k2)
}

/// 12개 조문짜리 상위 법령. 24개 문구를 `i % 6` 규칙으로 unit 에 배치한다.
///  0: 다른 조문의 조문 본문 1곳          -> 일치 1개 -> 그 unit
///  1: 다른 조문의 조문 본문 + 제1항 2곳   -> 같은 조문 일치 2개 -> 없음
///  2: 서로 다른 두 조문의 조문 본문 2곳   -> 일치 2개, 같은 조문 없음 -> 없음
///  3: 인용 조문(c)의 조문 본문 + 다른 조문 -> 같은 조문 일치 1개 -> c 조문 unit
///  4: 어디에도 없음                       -> 없음
///  5: 다른 조문의 제1항 1곳               -> 일치 1개 -> 그 항 unit
/// 자식은 항상 `법 제{c}조제2항` 을 인용하므로 인용 본문(제2항)에는 어떤 문구도 없다.
fn witness_parent() -> String {
    let mut art_phrases: Vec<Vec<String>> = vec![Vec::new(); 13];
    let mut para1_phrases: Vec<Vec<String>> = vec![Vec::new(); 13];
    for i in 0..24 {
        let (c, k0, k1, k2) = wplan(i);
        let p = wphrase(i);
        match i % 6 {
            0 => art_phrases[k0].push(p),
            1 => {
                art_phrases[k0].push(p.clone());
                para1_phrases[k0].push(p);
            }
            2 => {
                art_phrases[k1].push(p.clone());
                art_phrases[k2].push(p);
            }
            3 => {
                art_phrases[c].push(p.clone());
                art_phrases[k0].push(p);
            }
            4 => {}
            _ => para1_phrases[k0].push(p),
        }
    }
    let mut s = String::new();
    s.push_str("{\"id\":\"P70\",\"name\":\"가상시험법\",\"kind\":\"법률\",\"context\":false,\"articles\":[");
    for k in 1..=12usize {
        if k > 1 {
            s.push(',');
        }
        write!(s, "{{\"code\":{},\"text\":\"제{k}조(내용) ", k * 1000).unwrap();
        for p in &art_phrases[k] {
            write!(s, "{p} ").unwrap();
        }
        s.push_str("가나다\",\"deleted\":false,\"paras\":[");
        write!(s, "{{\"no\":1,\"text\":\"① ").unwrap();
        for p in &para1_phrases[k] {
            write!(s, "{p} ").unwrap();
        }
        s.push_str("세부\",\"deleted\":false,\"items\":[]},");
        write!(
            s,
            "{{\"no\":2,\"text\":\"② 세부 {k}\",\"deleted\":false,\"items\":[]}}"
        )
        .unwrap();
        s.push_str("]}");
    }
    s.push_str("]}\n");
    s
}

/// 문구 번호 목록을 인용하는 자식 법령(시행령). 문구마다 제2항을 인용한다.
fn witness_child(quotes: &[usize]) -> String {
    let mut s = String::new();
    s.push_str("{\"id\":\"C70\",\"name\":\"가상시험법 시행령\",\"kind\":\"대통령령\",\"context\":false,\"articles\":[");
    s.push_str("{\"code\":1000,\"text\":\"제1조(위임)\",\"deleted\":false,\"paras\":[");
    for (n, &i) in quotes.iter().enumerate() {
        if n > 0 {
            s.push(',');
        }
        let (c, ..) = wplan(i);
        write!(
            s,
            "{{\"no\":{},\"text\":\"법 제{c}조제2항에서 “{}”에 따른다. \",\"deleted\":false,\"items\":[]}}",
            n + 1,
            wphrase(i)
        )
        .unwrap();
    }
    s.push_str("]}]}\n");
    s
}

/// 규칙에 따른 기대 `wit_loc` (빈 문자열이면 증인 없음).
fn expected_wit(i: usize) -> String {
    let (c, k0, _, _) = wplan(i);
    match i % 6 {
        0 => format!("제{k0}조"),
        3 => format!("제{c}조"),
        5 => format!("제{k0}조제1항"),
        _ => String::new(),
    }
}

// ---------------------------------------------------------------- 1. 양성 (INV-10)

#[test]
fn witness_pick_rules_keep_exact_verdicts_and_witness_locations_70() {
    let d = Dir::new("witness_rules");
    let mut body = witness_parent();
    let quotes: Vec<usize> = (0..12).collect();
    body.push_str(&witness_child(&quotes));
    let laws = d.write("laws.jsonl", &body);
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(
        rows.len(),
        12,
        "위임 문구 12건이 모두 레코드가 되어야 함: {line}"
    );
    for (n, &i) in quotes.iter().enumerate() {
        let want = expected_wit(i);
        let got = rows[n]["wit_loc"].as_str().unwrap();
        assert_eq!(got, want, "문구 {i}(규칙 {}) 의 증인: {line}", i % 6);
        if want.is_empty() {
            assert_ne!(
                rows[n]["verdict"].as_str().unwrap(),
                "misplaced",
                "증인이 없으면 misplaced 가 아니다 (문구 {i})"
            );
        } else {
            assert_eq!(
                rows[n]["verdict"].as_str().unwrap(),
                "misplaced",
                "문구 {i}: {line}"
            );
            assert_eq!(rows[n]["grade"].as_str().unwrap(), "M", "문구 {i}");
        }
        assert_eq!(
            rows[n]["quote"].as_str().unwrap(),
            wphrase(i),
            "문구 순서 보존"
        );
    }
}

#[test]
fn witness_batched_ac_path_matches_per_phrase_path_70() {
    // 문구 12개(≤16, 기존 문구별 contains 경로)와 24개(>16, Aho-Corasick 일괄 스캔 경로)를
    // 같은 상위 법령에 대해 돌려 앞 12건의 레코드가 행 단위로 완전히 같은지 본다.
    let d = Dir::new("witness_paths");
    let parent = witness_parent();
    let small: Vec<usize> = (0..12).collect();
    let large: Vec<usize> = (0..24).collect();
    let laws_small = d.write("small.jsonl", &format!("{parent}{}", witness_child(&small)));
    let laws_large = d.write("large.jsonl", &format!("{parent}{}", witness_child(&large)));
    let (_ls, rows_small, _) = deleg(&d, &laws_small, "out_small");
    let (_ll, rows_large, _) = deleg(&d, &laws_large, "out_large");
    assert_eq!(rows_small.len(), 12);
    assert_eq!(rows_large.len(), 24, "대형 경로에서도 24건 전부 나와야 함");
    for (i, (a, b)) in rows_small.iter().zip(rows_large.iter()).enumerate() {
        assert_eq!(a, b, "문구별 스캔과 일괄 스캔의 {i}번째 레코드가 다름");
    }
    for (n, &i) in large.iter().enumerate() {
        assert_eq!(
            rows_large[n]["wit_loc"].as_str().unwrap(),
            expected_wit(i),
            "일괄 경로 문구 {i}(규칙 {})",
            i % 6
        );
    }
    // 일괄 경로에는 문구가 겹쳐 나타나는 경우(예: 같은 문구 여러 unit)가 포함되어 있고,
    // 규칙 1·2·4 처럼 증인이 없는 경우도 그대로 없어야 한다.
    assert!(rows_large
        .iter()
        .any(|r| r["wit_loc"].as_str().unwrap().is_empty()));
    assert!(rows_large.iter().any(|r| r["verdict"] == "misplaced"));
}

#[test]
fn location_chain_expansion_keeps_order_and_dedupes_70() {
    let d = Dir::new("range_positive");
    let parent = concat!(
        r#"{"id":"P70R","name":"가상시험법","kind":"법률","context":false,"articles":["#,
        r#"{"code":1000,"text":"제1조(내용) 가나다","deleted":false,"paras":["#,
        r#"{"no":1,"text":"① 다음 각 호와 같다.","deleted":false,"items":["#,
        r#"{"no":1000,"text":"1. 가목 기준","subs":["#,
        r#"{"no":1,"text":"가. 대통령령으로 정하는 목기준 전","deleted":false},"#,
        r#"{"no":2,"text":"나. 대통령령으로 정하는 목기준","deleted":false},"#,
        r#"{"no":3,"text":"다. 목기준 후","deleted":false}],"deleted":false},"#,
        r#"{"no":2000,"text":"2. 대통령령으로 정하는 호기준","subs":[],"deleted":false},"#,
        r#"{"no":3000,"text":"3. 다호 기준","subs":[],"deleted":false}]},"#,
        r#"{"no":2,"text":"② 대통령령으로 정하는 항기준","deleted":false,"items":[]},"#,
        r#"{"no":3,"text":"③ 다른 내용","deleted":false,"items":[]}]},"#,
        r#"{"code":2000,"text":"제2조(내용) 대통령령으로 정하는 조기준","deleted":false,"paras":[]},"#,
        r#"{"code":3000,"text":"제3조(내용) 가나다라","deleted":false,"paras":[]}]}"#,
    );
    let child = concat!(
        r#"{"id":"C70R","name":"가상시험법 시행령","kind":"대통령령","context":false,"articles":["#,
        r#"{"code":1000,"text":"제1조(위임)","deleted":false,"paras":["#,
        r#"{"no":1,"text":"법 제1조부터 제3조까지에서 “대통령령으로 정하는 조기준”에 따른다. ","deleted":false,"items":[]},"#,
        r#"{"no":2,"text":"법 제1조제1항부터 제3항까지에서 “대통령령으로 정하는 항기준”에 따른다. ","deleted":false,"items":[]},"#,
        r#"{"no":3,"text":"법 제1조제1항제1호부터 제3호까지에서 “대통령령으로 정하는 호기준”에 따른다. ","deleted":false,"items":[]},"#,
        r#"{"no":4,"text":"법 제1조제1항제1호가목부터 다목까지에서 “대통령령으로 정하는 목기준”에 따른다. ","deleted":false,"items":[]},"#,
        r#"{"no":5,"text":"법 제1조부터 제3조까지 및 제1조에서 “대통령령으로 정하는 조기준”에 따른다. ","deleted":false,"items":[]},"#,
        r#"{"no":6,"text":"법 제2조, 제2조에서 “대통령령으로 정하는 조기준”에 따른다. ","deleted":false,"items":[]}]}]}"#,
    );
    let laws = d.write("laws.jsonl", &format!("{parent}\n{child}\n"));
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(rows.len(), 6, "여섯 인용 모두 레코드가 되어야 함: {line}");
    for r in &rows {
        assert_eq!(
            r["verdict"].as_str().unwrap(),
            "exact",
            "전개된 대상에 문구가 있어야 함: {r}"
        );
        assert_eq!(r["grade"].as_str().unwrap(), "", "exact 는 grade 빈 문자열");
    }
    let locs: Vec<&str> = rows.iter().map(|r| r["loc"].as_str().unwrap()).collect();
    assert_eq!(
        locs,
        vec![
            "제1조부터제3조까지",
            "제1조제1항부터제3항까지",
            "제1조제1항제1호부터제3호까지",
            "제1조제1항제1호가목부터다목까지",
            "제1조부터제3조까지및제1조",
            "제2조",
        ],
        "대상이 둘 이상이면 loc 는 체인 문자열의 공백 제거본이고, 중복을 뺀 대상이 하나뿐이면 단일 위치로 쓴다"
    );
    assert!(
        !line.contains("articleRangeCapped"),
        "정상 범위(≤50조)에서는 상한 통계가 나오면 안 된다: {line}"
    );
}

// ---------------------------------------------------------------- 2. 음성 (INV-10)

#[test]
fn witness_batched_ac_path_reports_suffix_patterns_70() {
    // 문구 B = "국토교통부령으로 정하는 특별기준" 은 문구 A = "부령으로 정하는 특별기준" 을 접미사로 포함한다.
    // 둘 다 질의되면 Aho-Corasick 실패 링크의 출력 전파가 있어야 A 도 본문에서 찾힌다(#70).
    // 16개 빈 문구를 덧붙여 문구 종류를 18개로 만들어 일괄 스캔 경로(>16)를 타게 한다.
    let mut s = String::new();
    s.push_str("{\"id\":\"P70S\",\"name\":\"가상시험법\",\"kind\":\"법률\",\"context\":false,\"articles\":[");
    s.push_str("{\"code\":1000,\"text\":\"제1조(내용) 국토교통부령으로 정하는 특별기준\",\"deleted\":false,\"paras\":[]},");
    s.push_str(
        "{\"code\":2000,\"text\":\"제2조(인용) 가나다\",\"deleted\":false,\"paras\":[]}]}\n",
    );
    s.push_str("{\"id\":\"C70S\",\"name\":\"가상시험법 시행령\",\"kind\":\"대통령령\",\"context\":false,\"articles\":[{\"code\":1000,\"text\":\"제1조(위임)\",\"deleted\":false,\"paras\":[");
    let mut quotes: Vec<String> = (0..16)
        .map(|i| format!("대통령령으로 정하는 없음{i} 기준"))
        .collect();
    quotes.push("부령으로 정하는 특별기준".to_string());
    quotes.push("국토교통부령으로 정하는 특별기준".to_string());
    for (n, q) in quotes.iter().enumerate() {
        if n > 0 {
            s.push(',');
        }
        write!(
            s,
            "{{\"no\":{},\"text\":\"법 제2조에서 “{q}”에 따른다. \",\"deleted\":false,\"items\":[]}}",
            n + 1
        )
        .unwrap();
    }
    s.push_str("]}]}\n");
    let d = Dir::new("ac_suffix");
    let laws = d.write("laws.jsonl", &s);
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(rows.len(), 18, "{line}");
    for (n, r) in rows.iter().enumerate() {
        let want = if n < 16 { "" } else { "제1조" };
        assert_eq!(r["wit_loc"].as_str().unwrap(), want, "문구 {n}: {line}");
        if n >= 16 {
            assert_eq!(
                r["verdict"].as_str().unwrap(),
                "misplaced",
                "접미사 문구 {n}: {r}"
            );
        }
    }
}

#[test]
fn article_range_cap_boundary_keeps_50_and_caps_51_with_stat_70() {
    // 조문 60개. 문구는 제30조에만 있다.
    //  제1조부터 제52조까지: 중간 조문 제2조..제51조 = 50개 -> 전개 -> 제30조 포함 -> exact.
    //  제1조부터 제53조까지: 중간 51개 > ART_RANGE_MAX(50) -> 전개 안 함(양 끝만) -> 문구 없음
    //    -> 증인 검색이 제30조를 찾아 misplaced + articleRangeCapped 1.
    //  제3조부터 제1조까지: 뒤집힌 범위 -> 전개 없음 -> 마찬가지로 misplaced.
    let mut s = String::new();
    s.push_str("{\"id\":\"P70C\",\"name\":\"가상시험법\",\"kind\":\"법률\",\"context\":false,\"articles\":[");
    for k in 1..=60usize {
        if k > 1 {
            s.push(',');
        }
        let body = if k == 30 {
            "대통령령으로 정하는 기준30"
        } else {
            "가나다라"
        };
        write!(
            s,
            "{{\"code\":{},\"text\":\"제{k}조(내용) {body}\",\"deleted\":false,\"paras\":[]}}",
            k * 1000
        )
        .unwrap();
    }
    s.push_str("]}\n");
    s.push_str("{\"id\":\"C70C\",\"name\":\"가상시험법 시행령\",\"kind\":\"대통령령\",\"context\":false,\"articles\":[{\"code\":1000,\"text\":\"제1조(위임)\",\"deleted\":false,\"paras\":[");
    let quotes = [
        "법 제1조부터 제52조까지에서 “대통령령으로 정하는 기준30”에 따른다. ",
        "법 제1조부터 제53조까지에서 “대통령령으로 정하는 기준30”에 따른다. ",
        "법 제3조부터 제1조까지에서 “대통령령으로 정하는 기준30”에 따른다. ",
    ];
    for (n, q) in quotes.iter().enumerate() {
        if n > 0 {
            s.push(',');
        }
        write!(
            s,
            "{{\"no\":{},\"text\":\"{q}\",\"deleted\":false,\"items\":[]}}",
            n + 1
        )
        .unwrap();
    }
    s.push_str("]}]}\n");
    let d = Dir::new("range_cap");
    let laws = d.write("laws.jsonl", &s);
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[0]["verdict"].as_str().unwrap(),
        "exact",
        "50개 전개는 정상 범위 그대로: {line}"
    );
    assert_eq!(rows[0]["wit_loc"].as_str().unwrap(), "");
    for r in &rows[1..] {
        assert_eq!(
            r["verdict"].as_str().unwrap(),
            "misplaced",
            "상한 초과·역방향은 전개하지 않는다: {r}"
        );
        assert_eq!(
            r["wit_loc"].as_str().unwrap(),
            "제30조",
            "증인은 상위 법령 제30조 unit"
        );
    }
    assert_eq!(
        line.matches("articleRangeCapped 1").count(),
        1,
        "상한 초과 1건만 통계로 세고 정상 전개는 세지 않는다: {line}"
    );
}

#[test]
fn location_chain_range_does_not_expand_on_wrong_order_or_above_bounds_70() {
    // 항·호·목 범위의 기존 상한(50/50/28)을 넘으면 전개하지 않는 기존 동작을 그대로 유지한다.
    //  제1조제1항부터 제60항까지(간극 59 > 50) 안의 문구는 전개되지 않아 exact 가 될 수 없다.
    let mut s = String::new();
    s.push_str("{\"id\":\"P70B\",\"name\":\"가상시험법\",\"kind\":\"법률\",\"context\":false,\"articles\":[");
    s.push_str("{\"code\":1000,\"text\":\"제1조(내용) 가나다\",\"deleted\":false,\"paras\":[");
    for p in 1..=60usize {
        if p > 1 {
            s.push(',');
        }
        let body = if p == 30 {
            "대통령령으로 정하는 항기준"
        } else {
            "가나다"
        };
        write!(
            s,
            "{{\"no\":{p},\"text\":\"{body}\",\"deleted\":false,\"items\":[]}}"
        )
        .unwrap();
    }
    s.push_str("]}]}\n");
    s.push_str("{\"id\":\"C70B\",\"name\":\"가상시험법 시행령\",\"kind\":\"대통령령\",\"context\":false,\"articles\":[{\"code\":1000,\"text\":\"제1조(위임)\",\"deleted\":false,\"paras\":[{\"no\":1,\"text\":\"법 제1조제1항부터 제60항까지에서 “대통령령으로 정하는 항기준”에 따른다. \",\"deleted\":false,\"items\":[]}]}]}\n");
    let d = Dir::new("para_cap");
    let laws = d.write("laws.jsonl", &s);
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0]["verdict"].as_str().unwrap(),
        "misplaced",
        "간극 59>50 은 전개하지 않는다: {line}"
    );
    assert_eq!(rows[0]["wit_loc"].as_str().unwrap(), "제1조제30항");
}

#[test]
fn witness_multiple_hits_do_not_pick_ambiguous_witness_70() {
    // 같은 문구가 같은 조문의 여러 unit 에 있으면(같은 조문 일치 2개) 증인을 고르지 않는다.
    // 규칙 1(같은 조문 2 unit) 과 규칙 2(다른 조문 2 unit) 를 음성 사례로 고정한다.
    let d = Dir::new("witness_ambiguous");
    let parent = witness_parent();
    let quotes = [1usize, 2usize, 4usize];
    let laws = d.write("laws.jsonl", &format!("{parent}{}", witness_child(&quotes)));
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(rows.len(), 3);
    for r in &rows {
        assert_eq!(
            r["wit_loc"].as_str().unwrap(),
            "",
            "모호한 일치는 증인 없음: {r}"
        );
        assert_ne!(
            r["verdict"].as_str().unwrap(),
            "misplaced",
            "증인 없이는 misplaced 가 아니다: {r}"
        );
    }
    assert!(
        !line.contains("articleRangeCapped"),
        "범위 상한과 무관한 입력에서는 통계가 없다: {line}"
    );
}

#[test]
fn witness_same_article_two_matches_yields_no_witness_70() {
    // 신규 분기 고정 (INV-10): 증인 선택의 `same_n == 1` 경계 (#70).
    //  문구 P: 인용한 조문(제2조) 안에 일치 unit 이 2개(조문 본문+제1항) -> 같은 조문 일치 2개 -> 증인 없음.
    //          (`>= 1` 로 뮤테이션하면 제1항을 증인으로 골라 misplaced 가 되어 죽는다.)
    //  문구 B(양성 대조): 인용한 조문(제4조) 안에 일치 unit 이 정확히 1개 -> 그 unit 이 증인.
    let p = "대통령령으로 정하는 같은조문중복기준";
    let b = "대통령령으로 정하는 같은조문단일기준";
    let parent = format!(
        concat!(
            r#"{{"id":"P70D","name":"가상시험법","kind":"법률","context":false,"articles":["#,
            r#"{{"code":1000,"text":"제1조(내용) 가나다","deleted":false,"paras":[]}},"#,
            r#"{{"code":2000,"text":"제2조(내용) {p} 가나다","deleted":false,"paras":["#,
            r#"{{"no":1,"text":"① {p} 세부","deleted":false,"items":[]}},"#,
            r#"{{"no":2,"text":"② 세부","deleted":false,"items":[]}}]}},"#,
            r#"{{"code":4000,"text":"제4조(내용) {b} 라마바","deleted":false,"paras":["#,
            r#"{{"no":2,"text":"② 세부","deleted":false,"items":[]}}]}}]}}"#
        ),
        p = p,
        b = b
    );
    let child = format!(
        concat!(
            r#"{{"id":"C70D","name":"가상시험법 시행령","kind":"대통령령","context":false,"articles":["#,
            r#"{{"code":1000,"text":"제1조(위임)","deleted":false,"paras":["#,
            r#"{{"no":1,"text":"법 제2조제2항에서 “{p}”에 따른다. ","deleted":false,"items":[]}},"#,
            r#"{{"no":2,"text":"법 제4조제2항에서 “{b}”에 따른다. ","deleted":false,"items":[]}}]}}]}}"#
        ),
        p = p,
        b = b
    );
    let d = Dir::new("witness_same_article");
    let laws = d.write("laws.jsonl", &format!("{parent}\n{child}\n"));
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(rows.len(), 2, "두 문구 모두 레코드가 되어야 함: {line}");
    assert_eq!(rows[0]["quote"].as_str().unwrap(), p);
    assert_eq!(
        rows[0]["wit_loc"].as_str().unwrap(),
        "",
        "같은 조문에 일치 unit 이 2개면 증인을 고르지 않는다: {line}"
    );
    assert_ne!(
        rows[0]["verdict"].as_str().unwrap(),
        "misplaced",
        "증인이 없으면 misplaced 가 아니다: {}",
        rows[0]
    );
    assert_eq!(rows[1]["quote"].as_str().unwrap(), b);
    assert_eq!(
        rows[1]["wit_loc"].as_str().unwrap(),
        "제4조",
        "같은 조문 일치 1개는 그 unit 이 증인(양성 대조): {line}"
    );
    assert_eq!(
        rows[1]["verdict"].as_str().unwrap(),
        "misplaced",
        "{}",
        rows[1]
    );
    assert_eq!(rows[1]["grade"].as_str().unwrap(), "M");
}

#[test]
fn witness_ac_path_dedupes_repeated_phrase_within_one_unit_70() {
    // 신규 분기 고정 (INV-10): Aho-Corasick 경로의 unit 단위 중복 제거 `last_unit` 경계 (#70).
    //  문구 P 는 상위 법령 제1조 본문 한 unit 안에 2회 나온다. 질의는 17종(>16)이라 일괄 AC 스캔 경로를 타고,
    //  같은 unit 이 두 번 들어오더라도 한 번만 세어야 같은 조문 일치 1개 -> 그 unit 이 증인(misplaced, 제1조)이다.
    //  (`last_unit` 중복 제거를 빼면 hits 가 [0,0] 이 되어 같은 조문 일치 2개 -> 증인 없음으로 뒤바뀐다.)
    let p = "대통령령으로 정하는 중복단위기준";
    let parent = format!(
        concat!(
            r#"{{"id":"P70E","name":"가상시험법","kind":"법률","context":false,"articles":["#,
            r#"{{"code":1000,"text":"제1조(내용) {p} 첫째 {p} 둘째 가나다","deleted":false,"paras":["#,
            r#"{{"no":2,"text":"② 세부","deleted":false,"items":[]}}]}},"#,
            r#"{{"code":8000,"text":"제8조(내용) 가나다라","deleted":false,"paras":["#,
            r#"{{"no":2,"text":"② 세부","deleted":false,"items":[]}}]}}]}}"#
        ),
        p = p
    );
    // 문구 P(제1조제2항 인용) + 문구 16종(제8조제2항 인용, 상위 어디에도 없음) = 문구 종류 17 > 16(AC 경로).
    let mut child = String::new();
    child.push_str("{\"id\":\"C70E\",\"name\":\"가상시험법 시행령\",\"kind\":\"대통령령\",\"context\":false,\"articles\":[{\"code\":1000,\"text\":\"제1조(위임)\",\"deleted\":false,\"paras\":[");
    write!(
        child,
        "{{\"no\":1,\"text\":\"법 제1조제2항에서 “{p}”에 따른다. \",\"deleted\":false,\"items\":[]}}"
    )
    .unwrap();
    for i in 0..16usize {
        write!(
            child,
            ",{{\"no\":{},\"text\":\"법 제8조제2항에서 “대통령령으로 정하는 없음{i} 기준”에 따른다. \",\"deleted\":false,\"items\":[]}}",
            i + 2
        )
        .unwrap();
    }
    child.push_str("]}]}\n");
    let d = Dir::new("ac_unit_dedupe");
    let laws = d.write("laws.jsonl", &format!("{parent}\n{child}\n"));
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(rows.len(), 17, "17건 모두 레코드: {line}");
    assert_eq!(rows[0]["quote"].as_str().unwrap(), p);
    assert_eq!(
        rows[0]["wit_loc"].as_str().unwrap(),
        "제1조",
        "한 unit 안의 2회 일치는 1개로 세어 증인이 되어야 함: {line}"
    );
    assert_eq!(
        rows[0]["verdict"].as_str().unwrap(),
        "misplaced",
        "{}",
        rows[0]
    );
    for r in &rows[1..] {
        assert_eq!(
            r["wit_loc"].as_str().unwrap(),
            "",
            "없는 문구는 증인 없음: {r}"
        );
        assert_ne!(r["verdict"].as_str().unwrap(), "misplaced", "{r}");
    }
}

#[test]
fn witness_cache_key_distinguishes_cited_article_70() {
    // 신규 분기 고정 (INV-10): 증인 캐시 키 `(문구, 인용 조문 tcode)` 경계 (#70).
    //  문구 P 는 상위 제1조와 제2조 본문 두 곳에 있다(전체 일치 2개).
    //   레코드 1: 제1조제2항 인용 -> 같은 조문(제1조) 일치 1개 -> 증인 제1조(misplaced).
    //   레코드 2: 제3조제2항 인용 -> 같은 조문 일치 0개, 전체 2개 -> 증인 없음.
    //  (캐시 키를 tcode 무시 `(pi, 0)` 으로 뮤테이션하면 레코드 1 이 "같은 조문 없음(2개)" 결과를 재사용해 증인을 잃는다.)
    let p = "대통령령으로 정하는 캐시키기준";
    let parent = format!(
        concat!(
            r#"{{"id":"P70F","name":"가상시험법","kind":"법률","context":false,"articles":["#,
            r#"{{"code":1000,"text":"제1조(내용) {p} 가나다","deleted":false,"paras":["#,
            r#"{{"no":2,"text":"② 세부","deleted":false,"items":[]}}]}},"#,
            r#"{{"code":2000,"text":"제2조(내용) {p} 라마바","deleted":false,"paras":[]}},"#,
            r#"{{"code":3000,"text":"제3조(내용) 사아자","deleted":false,"paras":["#,
            r#"{{"no":2,"text":"② 세부","deleted":false,"items":[]}}]}}]}}"#
        ),
        p = p
    );
    let child = format!(
        concat!(
            r#"{{"id":"C70F","name":"가상시험법 시행령","kind":"대통령령","context":false,"articles":["#,
            r#"{{"code":1000,"text":"제1조(위임)","deleted":false,"paras":["#,
            r#"{{"no":1,"text":"법 제1조제2항에서 “{p}”에 따른다. ","deleted":false,"items":[]}},"#,
            r#"{{"no":2,"text":"법 제3조제2항에서 “{p}”에 따른다. ","deleted":false,"items":[]}}]}}]}}"#
        ),
        p = p
    );
    let d = Dir::new("witness_cache_key");
    let laws = d.write("laws.jsonl", &format!("{parent}\n{child}\n"));
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(rows.len(), 2, "{line}");
    assert_eq!(rows[0]["quote"].as_str().unwrap(), p);
    assert_eq!(
        rows[0]["wit_loc"].as_str().unwrap(),
        "제1조",
        "인용 조문(제1조)의 같은 조문 일치 1개를 골라야 한다: {line}"
    );
    assert_eq!(
        rows[0]["verdict"].as_str().unwrap(),
        "misplaced",
        "{}",
        rows[0]
    );
    assert_eq!(rows[1]["quote"].as_str().unwrap(), p);
    assert_eq!(
        rows[1]["wit_loc"].as_str().unwrap(),
        "",
        "인용 조문(제3조)과 무관한 두 일치는 증인 없음: {line}"
    );
    assert_ne!(
        rows[1]["verdict"].as_str().unwrap(),
        "misplaced",
        "{}",
        rows[1]
    );
}

#[test]
fn witness_query_answers_follow_child_law_offsets_70() {
    // 신규 분기 고정 (INV-10): 증인 질의 답을 자식 법령별 오프셋 `answers[base + qi]` 로 찾는 경계 (#70).
    //  자식 법령이 둘(각각 다른 부모와 문구로 증인 질의 1건씩)이라 두 번째 자식의 base=1 이다.
    //  (뮤테이션 `answers[qi]` 는 두 번째 자식이 첫 자식의 답(이미 take 되어 소진)을 읽어 증인을 잃는다.)
    let pa = "대통령령으로 정하는 알파오프셋기준";
    let pb = "대통령령으로 정하는 베타오프셋기준";
    let p1 = format!(
        concat!(
            r#"{{"id":"P70G1","name":"가상시험법","kind":"법률","context":false,"articles":["#,
            r#"{{"code":1000,"text":"제1조(내용) {pa} 가나다","deleted":false,"paras":[]}},"#,
            r#"{{"code":3000,"text":"제3조(내용) 세부","deleted":false,"paras":["#,
            r#"{{"no":2,"text":"② 세부","deleted":false,"items":[]}}]}}]}}"#
        ),
        pa = pa
    );
    let c1 = format!(
        concat!(
            r#"{{"id":"C70G1","name":"가상시험법 시행령","kind":"대통령령","context":false,"articles":["#,
            r#"{{"code":1000,"text":"제1조(위임)","deleted":false,"paras":["#,
            r#"{{"no":1,"text":"법 제3조제2항에서 “{pa}”에 따른다. ","deleted":false,"items":[]}}]}}]}}"#
        ),
        pa = pa
    );
    let p2 = format!(
        concat!(
            r#"{{"id":"P70G2","name":"다른시험법","kind":"법률","context":false,"articles":["#,
            r#"{{"code":2000,"text":"제2조(내용) {pb} 라마바","deleted":false,"paras":[]}},"#,
            r#"{{"code":4000,"text":"제4조(내용) 세부","deleted":false,"paras":["#,
            r#"{{"no":2,"text":"② 세부","deleted":false,"items":[]}}]}}]}}"#
        ),
        pb = pb
    );
    let c2 = format!(
        concat!(
            r#"{{"id":"C70G2","name":"다른시험법 시행령","kind":"대통령령","context":false,"articles":["#,
            r#"{{"code":1000,"text":"제1조(위임)","deleted":false,"paras":["#,
            r#"{{"no":1,"text":"법 제4조제2항에서 “{pb}”에 따른다. ","deleted":false,"items":[]}}]}}]}}"#
        ),
        pb = pb
    );
    let d = Dir::new("witness_offsets");
    let laws = d.write("laws.jsonl", &format!("{p1}\n{c1}\n{p2}\n{c2}\n"));
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(rows.len(), 2, "두 자식의 질의 모두 레코드: {line}");
    assert_eq!(rows[0]["dec_name"].as_str().unwrap(), "가상시험법 시행령");
    assert_eq!(rows[0]["wit_loc"].as_str().unwrap(), "제1조", "{line}");
    assert_eq!(
        rows[0]["verdict"].as_str().unwrap(),
        "misplaced",
        "{}",
        rows[0]
    );
    assert_eq!(rows[1]["dec_name"].as_str().unwrap(), "다른시험법 시행령");
    assert_eq!(
        rows[1]["wit_loc"].as_str().unwrap(),
        "제2조",
        "두 번째 자식의 질의는 자기 오프셋의 답(제2조)을 받아야 함: {line}"
    );
    assert_eq!(
        rows[1]["verdict"].as_str().unwrap(),
        "misplaced",
        "{}",
        rows[1]
    );
}

#[test]
fn article_range_index_skips_deleted_sorts_and_dedupes_codes_70() {
    // 조문 범위 중간 조문 수집을 정렬된 비삭제 조문 코드 색인(`ParentIdx::live_codes`)의 이진 탐색 구간으로
    // 바꾼 뒤에도 기존 mids 규칙과 같음을 고정한다 (#70, validNB-2).
    //  - 부모 articles 는 역순(53조..1조)으로 배치, 제30조는 삭제, 제2조는 중복 기재.
    //  - 제1조부터 제53조까지: 중간 코드 2..52 = 51개 중 삭제 제30조를 뺀 50개(≤ 상한)라 전개된다.
    //    (삭제를 세거나 중복을 거르지 않으면 51개/52개가 되어 상한 초과로 뒤집힌다.)
    //  - 문구는 제29조 본문에 있으므로 전개가 제29조를 포함해야 exact 다.
    let mut s = String::new();
    s.push_str("{\"id\":\"P70I\",\"name\":\"가상시험법\",\"kind\":\"법률\",\"context\":false,\"articles\":[");
    let mut first = true;
    for n in (1..=53usize).rev() {
        let body = match n {
            30 => "삭제된 조문".to_string(),
            29 => "대통령령으로 정하는 범위색인기준".to_string(),
            _ => "가나다".to_string(),
        };
        for dup in 0..if n == 2 { 2 } else { 1 } {
            if !first {
                s.push(',');
            }
            first = false;
            let del = if n == 30 { "true" } else { "false" };
            let body = if dup == 1 {
                "중복 기재".to_string()
            } else {
                body.clone()
            };
            write!(
                s,
                "{{\"code\":{},\"text\":\"제{n}조(내용) {body}\",\"deleted\":{del},\"paras\":[]}}",
                n * 1000
            )
            .unwrap();
        }
    }
    s.push_str("]}\n");
    s.push_str("{\"id\":\"C70I\",\"name\":\"가상시험법 시행령\",\"kind\":\"대통령령\",\"context\":false,\"articles\":[{\"code\":1000,\"text\":\"제1조(위임)\",\"deleted\":false,\"paras\":[{\"no\":1,\"text\":\"법 제1조부터 제53조까지에서 “대통령령으로 정하는 범위색인기준”에 따른다. \",\"deleted\":false,\"items\":[]}]}]}\n");
    let d = Dir::new("range_index");
    let laws = d.write("laws.jsonl", &s);
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(rows.len(), 1, "{line}");
    assert_eq!(
        rows[0]["verdict"].as_str().unwrap(),
        "exact",
        "삭제 조문 제외 50개 전개로 제29조에 도달해야 함: {line}"
    );
    assert!(
        !line.contains("articleRangeCapped"),
        "삭제 조문을 상한 수에 넣으면 안 된다: {line}"
    );
    assert!(
        !line.contains("targetDeleted"),
        "삭제 조문은 중간 대상에 없다: {line}"
    );
    assert!(!line.contains("articleMissing"), "{line}");
}

#[test]
fn witness_ac_failure_link_transition_finds_suffix_pattern_70() {
    // 신규 분기 고정 (INV-10): Aho-Corasick `Ac::scan` 의 비루트 실패 링크 전이 `s = self.fail[s]` (#70).
    //  본문은 `국토교통부령으로 정하는 기준`만 가진다.
    //  질의 묶음(18 > 16, AC 경로)에 긴 패턴 `국토교통부령으로 정하는 특례`(본문과 `국토교통부령으로정하는` 까지 일치 후 불일치)와
    //  접미 패턴 `부령으로 정하는 기준`을 둔다. 실패 링크를 타고 접미 패턴 노드로 내려가야 `부령으로 정하는 기준`이 찾힌다.
    //  (`s = 0` 으로 뮤테이션하면 접미 패턴을 놓쳐 증인이 사라진다.)
    let suffix = "부령으로 정하는 기준";
    let long = "국토교통부령으로 정하는 특례";
    let parent = format!(concat!(
        r#"{{"id":"P70J","name":"가상시험법","kind":"법률","context":false,"articles":["#,
        r#"{{"code":1000,"text":"제1조(내용) 국토교통부령으로 정하는 기준","deleted":false,"paras":[]}},"#,
        r#"{{"code":2000,"text":"제2조(인용) 가나다","deleted":false,"paras":["#,
        r#"{{"no":2,"text":"② 세부","deleted":false,"items":[]}}]}}]}}"#
    ));
    let mut child = String::new();
    child.push_str("{\"id\":\"C70J\",\"name\":\"가상시험법 시행령\",\"kind\":\"대통령령\",\"context\":false,\"articles\":[{\"code\":1000,\"text\":\"제1조(위임)\",\"deleted\":false,\"paras\":[");
    write!(
        child,
        "{{\"no\":1,\"text\":\"법 제2조제2항에서 “{suffix}”에 따른다. \",\"deleted\":false,\"items\":[]}},"
    )
    .unwrap();
    write!(
        child,
        "{{\"no\":2,\"text\":\"법 제2조제2항에서 “{long}”에 따른다. \",\"deleted\":false,\"items\":[]}}"
    )
    .unwrap();
    for i in 0..16usize {
        write!(
            child,
            ",{{\"no\":{},\"text\":\"법 제2조제2항에서 “대통령령으로 정하는 없음{i} 기준”에 따른다. \",\"deleted\":false,\"items\":[]}}",
            i + 3
        )
        .unwrap();
    }
    child.push_str("]}]}\n");
    let d = Dir::new("ac_fail_link");
    let laws = d.write("laws.jsonl", &format!("{parent}\n{child}"));
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(rows.len(), 18, "18건 모두 레코드: {line}");
    assert_eq!(rows[0]["quote"].as_str().unwrap(), suffix);
    assert_eq!(
        rows[0]["wit_loc"].as_str().unwrap(),
        "제1조",
        "실패 링크 전이로 접미 패턴을 찾아 증인을 골라야 함: {line}"
    );
    assert_eq!(
        rows[0]["verdict"].as_str().unwrap(),
        "misplaced",
        "{}",
        rows[0]
    );
    assert_eq!(rows[1]["quote"].as_str().unwrap(), long);
    for r in &rows[1..] {
        assert_eq!(
            r["wit_loc"].as_str().unwrap(),
            "",
            "없는 문구는 증인 없음: {r}"
        );
        assert_ne!(r["verdict"].as_str().unwrap(), "misplaced", "{r}");
    }
}

#[test]
fn article_range_cap_deleted_endpoints_keep_record_70() {
    // validNB-2 경계: 상위 법령의 양 끝 조문이 삭제되어 있고 중간 생존 조문이 상한(50)을 넘을 때,
    //  레코드 1: 제1조부터 제52조까지 (삭제 양 끝, 중간 50개 살아 있음) -> 전개 -> 제30조 도달 -> exact.
    //  레코드 2: 제1조부터 제60조까지 (삭제 양 끝, 중간 57개 > 50) -> 상한 초과로 중간 생략하되,
    //    삭제된 양 끝 대신 구간 안의 살아 있는 첫(제2조)·마지막(제59조) 조문을 대체 경계로 남긴다.
    //    따라서 레코드가 통째로 사라지지 않고 misplaced(증인 제30조) + articleRangeCapped 1 로 남는다.
    let p = "대통령령으로 정하는 경계대체기준";
    let mut s = String::new();
    s.push_str("{\"id\":\"P70K\",\"name\":\"가상시험법\",\"kind\":\"법률\",\"context\":false,\"articles\":[");
    for n in 1..=60usize {
        if n > 1 {
            s.push(',');
        }
        let del = if n == 1 || n == 52 || n == 60 {
            "true"
        } else {
            "false"
        };
        let body = if n == 30 { p } else { "가나다" };
        write!(
            s,
            "{{\"code\":{},\"text\":\"제{n}조(내용) {body}\",\"deleted\":{del},\"paras\":[]}}",
            n * 1000
        )
        .unwrap();
    }
    s.push_str("]}\n");
    write!(
        s,
        concat!(
            "{{\"id\":\"C70K\",\"name\":\"가상시험법 시행령\",\"kind\":\"대통령령\",\"context\":false,\"articles\":[",
            "{{\"code\":1000,\"text\":\"제1조(위임)\",\"deleted\":false,\"paras\":[",
            "{{\"no\":1,\"text\":\"법 제1조부터 제52조까지에서 “{p}”에 따른다. \",\"deleted\":false,\"items\":[]}},",
            "{{\"no\":2,\"text\":\"법 제1조부터 제60조까지에서 “{p}”에 따른다. \",\"deleted\":false,\"items\":[]}}]}}]}}\n"
        ),
        p = p
    )
    .unwrap();
    let d = Dir::new("range_cap_deleted_ends");
    let laws = d.write("laws.jsonl", &s);
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(
        rows.len(),
        2,
        "삭제 양 끝 + 상한 초과에서도 레코드가 유지되어야 함: {line}"
    );
    assert_eq!(
        rows[0]["verdict"].as_str().unwrap(),
        "exact",
        "50개 전개는 제30조에 도달: {line}"
    );
    assert_eq!(
        rows[1]["verdict"].as_str().unwrap(),
        "misplaced",
        "상한 초과는 대체 경계(제2조·제59조)로 비교하고 레코드를 버리지 않는다: {}",
        rows[1]
    );
    assert_eq!(
        rows[1]["wit_loc"].as_str().unwrap(),
        "제30조",
        "{}",
        rows[1]
    );
    assert_eq!(rows[1]["grade"].as_str().unwrap(), "M");
    assert_eq!(
        line.matches("articleRangeCapped 1").count(),
        1,
        "상한 초과 1건만 통계로 센다: {line}"
    );
    assert!(
        !line.contains("targetDeleted"),
        "살아 있는 대체 경계가 있으면 targetDeleted 로 세지 않는다: {line}"
    );
}

#[test]
fn article_range_cap_each_substitute_endpoint_matches_exact_phrase_70() {
    // INV-10 (#70, 재검증 validNB-1 + 댓글 7991148867 validNB-1):
    // 상한(50) 초과 범위 `제1조부터 제60조까지` 에서 양 끝(제1조·제60조)의 삭제 여부에 따른
    // 대체 경계(제2조 `mids.first()`, 제59조 `mids.last()`) 양성(`exact`)·음성(`misplaced` + 증인 위치)
    // 2x2x2 = 8케이스 대조 행렬을 모두 고정한다.
    //  - 삭제된 끝만 대체 경계로 편입되어 `exact` 가 되어야 하며(M11/M12/N3/N4 검출),
    //  - 살아 있는 끝 쪽의 중간 조문(제2조 또는 제59조)은 대체 경계로 편입되지 않고 `misplaced` 로
    //    남아야 한다(`codes.binary_search(&prev.art/&tgt.art).is_err()` 가드를 `true` 로 약화하는 N1/N2 검출).
    let p_first = "대통령령으로 정하는 첫생존대체경계기준";
    let p_last = "대통령령으로 정하는 끝생존대체경계기준";
    let mk_parent = |id: &str, name: &str, del_first: bool, del_last: bool| -> String {
        let mut s = String::new();
        write!(
            s,
            "{{\"id\":{id:?},\"name\":{name:?},\"kind\":\"법률\",\"context\":false,\"articles\":["
        )
        .unwrap();
        for n in 1..=60usize {
            if n > 1 {
                s.push(',');
            }
            let del = (n == 1 && del_first) || (n == 60 && del_last);
            let body = if n == 2 {
                p_first
            } else if n == 59 {
                p_last
            } else {
                "가나다"
            };
            write!(
                s,
                "{{\"code\":{},\"text\":\"제{n}조(내용) {body}\",\"deleted\":{del},\"paras\":[]}}",
                n * 1000
            )
            .unwrap();
        }
        s.push_str("]}\n");
        s
    };
    let mk_child = |cid: &str, cname: &str| -> String {
        format!(
            concat!(
                "{{\"id\":{cid:?},\"name\":{cname:?},\"kind\":\"대통령령\",\"context\":false,\"articles\":[",
                "{{\"code\":1000,\"text\":\"제1조(위임)\",\"deleted\":false,\"paras\":[",
                "{{\"no\":1,\"text\":\"법 제1조부터 제60조까지에서 “{pf}”에 따른다. \",\"deleted\":false,\"items\":[]}},",
                "{{\"no\":2,\"text\":\"법 제1조부터 제60조까지에서 “{pl}”에 따른다. \",\"deleted\":false,\"items\":[]}}]}}]}}\n"
            ),
            cid = cid,
            cname = cname,
            pf = p_first,
            pl = p_last
        )
    };

    // 1) 양 끝(제1조·제60조) 모두 삭제 -> (p_first: exact, p_last: exact)
    // 2) 앞 끝(제1조)만 삭제·뒤 끝(제60조) 생존 -> (p_first: exact, p_last: misplaced@제59조)
    // 3) 앞 끝(제1조) 생존·뒤 끝(제60조)만 삭제 -> (p_first: misplaced@제2조, p_last: exact)
    // 4) 양 끝(제1조·제60조) 모두 생존 -> (p_first: misplaced@제2조, p_last: misplaced@제59조)
    let mut laws_txt = String::new();
    for (pid, cid, pname, del_first, del_last) in [
        ("P70L1", "C70L1", "첫째시험법", true, true),
        ("P70L2", "C70L2", "둘째시험법", true, false),
        ("P70L3", "C70L3", "셋째시험법", false, true),
        ("P70L4", "C70L4", "넷째시험법", false, false),
    ] {
        laws_txt.push_str(&mk_parent(pid, pname, del_first, del_last));
        laws_txt.push_str(&mk_child(cid, &format!("{pname} 시행령")));
    }

    let d = Dir::new("range_cap_each_substitute_exact");
    let laws = d.write("laws.jsonl", &laws_txt);
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(
        rows.len(),
        8,
        "2x2x2 대조 8건 모두 레코드로 남아야 함: {line}"
    );
    let expected: [(&str, &str, &str, &str); 8] = [
        ("C70L1", p_first, "exact", ""),
        ("C70L1", p_last, "exact", ""),
        ("C70L2", p_first, "exact", ""),
        ("C70L2", p_last, "misplaced", "제59조"),
        ("C70L3", p_first, "misplaced", "제2조"),
        ("C70L3", p_last, "exact", ""),
        ("C70L4", p_first, "misplaced", "제2조"),
        ("C70L4", p_last, "misplaced", "제59조"),
    ];
    for (idx, (r, (want_dec, want_quote, want_verdict, want_wit))) in
        rows.iter().zip(expected.iter()).enumerate()
    {
        assert_eq!(r["dec"].as_str().unwrap(), *want_dec, "case {idx}: {r}");
        assert_eq!(r["quote"].as_str().unwrap(), *want_quote, "case {idx}: {r}");
        assert_eq!(
            r["verdict"].as_str().unwrap(),
            *want_verdict,
            "case {idx} 삭제된 끝만 exact 이고 생존 끝 쪽 중간 조문은 misplaced 여야 함(M11/M12/N1/N2 대조): {r}"
        );
        assert_eq!(
            r["wit_loc"].as_str().unwrap(),
            *want_wit,
            "case {idx} 증인 위치 불일치: {r}"
        );
    }
    assert!(
        line.contains("articleRangeCapped 8"),
        "상한 초과 8건 집계 확인: {line}"
    );
    assert!(!line.contains("targetDeleted"), "{line}");
}

#[test]
fn article_range_cap_live_endpoint_does_not_substitute_mid_phrase_70() {
    // INV-10 (#70, 재검증 댓글 7991148867 validNB-1 음성·양성 대조):
    // 상한(50) 초과 범위 `제1조부터 제60조까지` 에서 끝 조문이 살아 있을 때는
    // `codes.binary_search(&prev.art).is_err()` / `(&tgt.art).is_err()` 가드가 대체 경계 편입을 막아,
    // 첫·마지막 중간 조문(제2조·제59조)에 있는 위임 문구가 `exact` 로 둔갑하지 않고
    // `misplaced`(증인 `제2조` / `제59조`)로 판정되어야 한다.
    //  - N1 변이(`prev` 가드 -> `true`): 살아 있는 제1조 뒤 제2조 문구를 `exact` 로 오판.
    //  - N2 변이(`tgt` 가드 -> `true`): 살아 있는 제60조 앞 제59조 문구를 `exact` 로 오판.
    // 양 끝 모두 생존(음성 2건) 및 한쪽 끝만 생존·반대쪽 끝 삭제(음성 1건 + 양성 1건씩 총 4건)를 함께 고정한다.
    let p_first = "대통령령으로 정하는 첫중간비가드대조기준";
    let p_last = "대통령령으로 정하는 끝중간비가드대조기준";
    let mk_parent = |id: &str, name: &str, del_first: bool, del_last: bool| -> String {
        let mut s = String::new();
        write!(
            s,
            "{{\"id\":{id:?},\"name\":{name:?},\"kind\":\"법률\",\"context\":false,\"articles\":["
        )
        .unwrap();
        for n in 1..=60usize {
            if n > 1 {
                s.push(',');
            }
            let del = (n == 1 && del_first) || (n == 60 && del_last);
            let body = if n == 2 {
                p_first
            } else if n == 59 {
                p_last
            } else {
                "가나다"
            };
            write!(
                s,
                "{{\"code\":{},\"text\":\"제{n}조(내용) {body}\",\"deleted\":{del},\"paras\":[]}}",
                n * 1000
            )
            .unwrap();
        }
        s.push_str("]}\n");
        s
    };
    let mk_child = |cid: &str, cname: &str| -> String {
        format!(
            concat!(
                "{{\"id\":{cid:?},\"name\":{cname:?},\"kind\":\"대통령령\",\"context\":false,\"articles\":[",
                "{{\"code\":1000,\"text\":\"제1조(위임)\",\"deleted\":false,\"paras\":[",
                "{{\"no\":1,\"text\":\"법 제1조부터 제60조까지에서 “{pf}”에 따른다. \",\"deleted\":false,\"items\":[]}},",
                "{{\"no\":2,\"text\":\"법 제1조부터 제60조까지에서 “{pl}”에 따른다. \",\"deleted\":false,\"items\":[]}}]}}]}}\n"
            ),
            cid = cid,
            cname = cname,
            pf = p_first,
            pl = p_last
        )
    };

    // 1) 양 끝(제1조·제60조) 모두 생존: 제2조(p_first)·제59조(p_last) 모두 대체 편입 금지 -> misplaced(제2조/제59조).
    let mut laws_txt = mk_parent("P70G1", "첫째가드법", false, false);
    laws_txt.push_str(&mk_child("C70G1", "첫째가드법 시행령"));
    // 2) 앞 끝(제1조) 삭제·뒤 끝(제60조) 생존: p_first 는 대체 편입(exact), 반대쪽 p_last 는 편입 금지(misplaced 제59조).
    laws_txt.push_str(&mk_parent("P70G2", "둘째가드법", true, false));
    laws_txt.push_str(&mk_child("C70G2", "둘째가드법 시행령"));
    // 3) 앞 끝(제1조) 생존·뒤 끝(제60조) 삭제: 반대쪽 p_first 는 편입 금지(misplaced 제2조), p_last 는 대체 편입(exact).
    laws_txt.push_str(&mk_parent("P70G3", "셋째가드법", false, true));
    laws_txt.push_str(&mk_child("C70G3", "셋째가드법 시행령"));

    let d = Dir::new("range_cap_live_endpoint_guard_neg");
    let laws = d.write("laws.jsonl", &laws_txt);
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(
        rows.len(),
        6,
        "양 끝 생존·한쪽 생존 대조 6건 모두 레코드로 남아야 함: {line}"
    );

    let expected: [(&str, &str, &str, &str); 6] = [
        ("C70G1", p_first, "misplaced", "제2조"),
        ("C70G1", p_last, "misplaced", "제59조"),
        ("C70G2", p_first, "exact", ""),
        ("C70G2", p_last, "misplaced", "제59조"),
        ("C70G3", p_first, "misplaced", "제2조"),
        ("C70G3", p_last, "exact", ""),
    ];
    for (idx, &(cid, quote, verdict, wit_loc)) in expected.iter().enumerate() {
        let r = &rows[idx];
        assert_eq!(r["dec"].as_str().unwrap(), cid, "row {idx}: {r}");
        assert_eq!(r["quote"].as_str().unwrap(), quote, "row {idx}: {r}");
        assert_eq!(
            r["verdict"].as_str().unwrap(),
            verdict,
            "row {idx} ({cid}) 살아 있는 끝 조문 쪽 중간 문구는 대체 경계로 전개되면 안 됨: {r}"
        );
        assert_eq!(
            r["wit_loc"].as_str().unwrap(),
            wit_loc,
            "row {idx} ({cid}) 증인 위치 단언 불일치: {r}"
        );
    }
    assert!(
        line.contains("articleRangeCapped 6"),
        "상한 초과 6건 집계 확인: {line}"
    );
    assert!(!line.contains("targetDeleted"), "{line}");
}

#[test]
fn witness_ac_new_multihop_failure_link_inherits_suffix_output_70() {
    // INV-10 (#70, 재검증 validNB-2): `Ac::new` BFS 실패 링크 구축의 다중 홉 루프(`f = ac.fail[f]`)를 고정한다.
    //  - 짧은 접미 패턴 P2 = `부령으로 정하는 기준` (`부` -> `령` ...)
    //  - 긴 패턴 P1 = `부부장부부령으로 정하는 기준` (`부` -> `부` -> `장` -> `부` -> `부` -> `령` ...)
    //  `Ac::new` 에서 노드 `부부장부부` 의 실패 링크는 `부부`(깊이 2)이고 `부부` 에는 `령` 간선이 없다(`장`만 존재).
    //  따라서 자식 `부부장부부령` 의 실패 링크를 구할 때 `f = fail["부부"] = "부"` 로 1-hop 더 내려가야
    //  `next["부"]['령'] = "부령"` 과 연결되어 `out` 상속으로 P2 가 함께 검출된다.
    //  (`f = ac.fail[f]` 를 `ac.fail[u] = 0; break;` 로 변이하면 상위 제1조 본문 `부부장부부령으로 정하는 기준`
    //  스캔 시 불일치가 0회라 `Ac::scan` 전이로도 복구되지 않고 P2 증인을 완전히 놓친다.)
    let p_short = "부령으로 정하는 기준";
    let p_long = "부부장부부령으로 정하는 기준";
    let parent = format!(
        concat!(
            r#"{{"id":"P70M","name":"가상시험법","kind":"법률","context":false,"articles":["#,
            r#"{{"code":1000,"text":"제1조(내용) {pl}","deleted":false,"paras":[]}},"#,
            r#"{{"code":2000,"text":"제2조(인용) 가나다","deleted":false,"paras":["#,
            r#"{{"no":2,"text":"② 세부","deleted":false,"items":[]}}]}}]}}"#
        ),
        pl = p_long
    );
    let mut child = String::new();
    child.push_str("{\"id\":\"C70M\",\"name\":\"가상시험법 시행령\",\"kind\":\"대통령령\",\"context\":false,\"articles\":[{\"code\":1000,\"text\":\"제1조(위임)\",\"deleted\":false,\"paras\":[");
    write!(
        child,
        "{{\"no\":1,\"text\":\"법 제2조제2항에서 “{p_short}”에 따른다. \",\"deleted\":false,\"items\":[]}},"
    )
    .unwrap();
    write!(
        child,
        "{{\"no\":2,\"text\":\"법 제2조제2항에서 “{p_long}”에 따른다. \",\"deleted\":false,\"items\":[]}}"
    )
    .unwrap();
    for i in 0..16usize {
        write!(
            child,
            ",{{\"no\":{},\"text\":\"법 제2조제2항에서 “대통령령으로 정하는 없음{i} 기준”에 따른다. \",\"deleted\":false,\"items\":[]}}",
            i + 3
        )
        .unwrap();
    }
    child.push_str("]}]}\n");

    let d = Dir::new("ac_new_multihop_fail");
    let laws = d.write("laws.jsonl", &format!("{parent}\n{child}"));
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(rows.len(), 18, "18건(>16, AC 경로) 모두 레코드: {line}");
    assert_eq!(rows[0]["quote"].as_str().unwrap(), p_short);
    assert_eq!(
        rows[0]["wit_loc"].as_str().unwrap(),
        "제1조",
        "Ac::new 다중 홉 실패 링크(f = ac.fail[f])로 P2 출력이 상속되어야 제1조 증인을 찾는다: {}",
        rows[0]
    );
    assert_eq!(
        rows[0]["verdict"].as_str().unwrap(),
        "misplaced",
        "{}",
        rows[0]
    );
    assert_eq!(rows[1]["quote"].as_str().unwrap(), p_long);
    assert_eq!(rows[1]["wit_loc"].as_str().unwrap(), "제1조", "{}", rows[1]);
    assert_eq!(
        rows[1]["verdict"].as_str().unwrap(),
        "misplaced",
        "{}",
        rows[1]
    );
    for r in &rows[2..] {
        assert_eq!(r["wit_loc"].as_str().unwrap(), "", "{r}");
        assert_ne!(r["verdict"].as_str().unwrap(), "misplaced", "{r}");
    }
}

// ---------------------------------------------------------------- 3. 선형 시간 회귀 (입력 2배 비율)

/// H2 벤치 입력: 상위 법령 P개 조문(제1조에 서로 다른 위임 문구 Q개), 자식 시행령이 제2조를 인용하며
/// Q개 문구를 쓴다. 모든 문구가 인용 본문에 없어 증인 검색(문구마다 상위 법령 전체 unit)이 일어난다.
fn h2_laws(p: usize, q: usize) -> String {
    let filler = "가나다라마바사아자차카타파하".repeat(25);
    let mut s = String::with_capacity(p * 400 + q * 80);
    s.push_str("{\"id\":\"P_H2\",\"name\":\"시험위임법\",\"kind\":\"법률\",\"context\":false,\"articles\":[");
    for n in 1..=p {
        if n > 1 {
            s.push(',');
        }
        write!(s, "{{\"code\":{},\"text\":\"", n * 1000).unwrap();
        if n == 1 {
            s.push_str("제1조(기준) ");
            for i in 0..q {
                write!(s, "대통령령으로 정하는 기준{i} ").unwrap();
            }
            s.push_str(&filler);
        } else {
            write!(s, "제{n}조(내용) ").unwrap();
            s.push_str(&filler);
        }
        s.push_str("\",\"deleted\":false,\"paras\":[]}");
    }
    s.push_str("]}\n");
    s.push_str("{\"id\":\"C_H2\",\"name\":\"시험위임법 시행령\",\"kind\":\"대통령령\",\"context\":false,\"articles\":[");
    let per = 20usize;
    let mut pi = 0usize;
    let mut first = true;
    while pi < q {
        if !first {
            s.push(',');
        }
        first = false;
        let end = (pi + per).min(q);
        let no = pi / per + 1;
        let mut chunk = String::new();
        for i in pi..end {
            write!(
                chunk,
                "법 제2조에서 “대통령령으로 정하는 기준{i}”에 따른다. "
            )
            .unwrap();
        }
        write!(
            s,
            "{{\"code\":{},\"text\":\"제{no}조(위임)\",\"deleted\":false,\"paras\":[{{\"no\":1,\"text\":\"{chunk}\",\"deleted\":false,\"items\":[]}}]}}",
            no * 1000
        )
        .unwrap();
        pi = end;
    }
    s.push_str("]}\n");
    s
}

/// H1 벤치 입력: 상위 법령에 51*R+1개 조문, 자식은 49개 중간 조문을 가진 범위 R개를 `및` 으로 이어 인용한다.
/// 범위마다 전개 상한(50) 이내라 모든 중간 조문이 전개되어 `out` 이 커진다.
fn h1_laws(ranges: usize) -> String {
    let maxa = 51 * ranges + 1;
    let mut s = String::with_capacity(maxa * 120);
    s.push_str("{\"id\":\"P_H1\",\"name\":\"시험위임법\",\"kind\":\"법률\",\"context\":false,\"articles\":[");
    for n in 1..=maxa {
        if n > 1 {
            s.push(',');
        }
        write!(
            s,
            "{{\"code\":{},\"text\":\"제{n}조(내용) 가나다라마바사아자차 대통령령으로 정하는 기준{n}\",\"deleted\":false,\"paras\":[]}}",
            n * 1000
        )
        .unwrap();
    }
    s.push_str("]}\n");
    let mut chain = String::new();
    for k in 0..ranges {
        if k > 0 {
            chain.push_str(" 및 ");
        }
        let a = 51 * k + 1;
        let b = 51 * k + 51;
        write!(chain, "제{a}조부터 제{b}조까지").unwrap();
    }
    let text = format!("법 {chain}에서 “대통령령으로 정하는 기준”에 따른다.");
    write!(
        s,
        "{{\"id\":\"C_H1\",\"name\":\"시험위임법 시행령\",\"kind\":\"대통령령\",\"context\":false,\"articles\":[{{\"code\":1000,\"text\":\"제1조(위임)\",\"deleted\":false,\"paras\":[{{\"no\":1,\"text\":\"{text}\",\"deleted\":false,\"items\":[]}}]}}]}}\n"
    )
    .unwrap();
    s
}

/// 같은 입력을 `n`번 돌려 가장 빠른 벽시계 초를 돌려준다.
fn best_seconds(laws: &str, out: &str, n: usize) -> f64 {
    let mut best = f64::MAX;
    for _ in 0..n {
        let _ = fs::remove_dir_all(out);
        let t0 = Instant::now();
        let o = Command::new(BIN)
            .args(["deleg", "--laws", laws, "--out", out, "--no-lean"])
            .stdin(Stdio::null())
            .output()
            .expect("klaw-tables deleg 실행");
        let dt = t0.elapsed().as_secs_f64();
        let e = err(&o);
        assert!(o.status.success(), "벤치 deleg 실패: {e}");
        best = best.min(dt);
    }
    best
}

#[test]
fn witness_lookup_time_scales_linearly_with_input_70() {
    // 수정 전: 증인 검색이 문구마다 상위 법령 전체 unit 을 다시 훑어 입력(조문 수·문구 수) 2배에 시간이
    // 약 3.8배(0.96s→3.67s)로 뛰었다. 수정 후: 일괄 스캔으로 약 2.2배(0.37s→0.83s)다 (#70).
    let d = Dir::new("perf_h2");
    let laws1 = d.write("h2_1.jsonl", &h2_laws(2000, 800));
    let laws2 = d.write("h2_2.jsonl", &h2_laws(4000, 1600));
    // 벤치 입력이 실제로 증인 검색 경로를 타는지 먼저 확인한다(800/1600건 모두 다른 위치).
    let (line1, rows1, _) = deleg(&d, &laws1, "check1");
    assert_eq!(rows1.len(), 800);
    assert!(
        line1.contains("다른 위치 800"),
        "증인 검색이 일어나야 벤치가 유효하다: {line1}"
    );
    let (line2, rows2, _) = deleg(&d, &laws2, "check2");
    assert_eq!(rows2.len(), 1600);
    assert!(line2.contains("다른 위치 1600"), "{line2}");
    let t1 = best_seconds(&laws1, &d.s("out1"), 3);
    let t2 = best_seconds(&laws2, &d.s("out2"), 3);
    let ratio = t2 / t1;
    assert!(
        ratio < 2.8,
        "입력 2배에 시간이 {ratio:.2}배({t1:.3}s → {t2:.3}s): 선형이면 약 2배여야 함 (#70)"
    );
}

#[test]
fn article_range_expansion_time_scales_linearly_with_input_70() {
    // 수정 전: 범위 전개의 `out.contains` 가 이차라 입력 2배에 시간이 약 3.3배(0.90s→2.98s)로 뛰었다.
    // 수정 후: HashSet 중복 제거로 약 2.0배(0.31s→0.63s)다 (#70).
    let d = Dir::new("perf_h1");
    let laws1 = d.write("h1_1.jsonl", &h1_laws(300));
    let laws2 = d.write("h1_2.jsonl", &h1_laws(600));
    let (line1, rows1, _) = deleg(&d, &laws1, "check1");
    assert_eq!(rows1.len(), 1);
    assert_eq!(rows1[0]["verdict"].as_str().unwrap(), "exact", "{line1}");
    assert!(
        !line1.contains("articleRangeCapped"),
        "상한 이내 범위만 써야 벤치가 유효하다: {line1}"
    );
    let (_l2, rows2, _) = deleg(&d, &laws2, "check2");
    assert_eq!(rows2.len(), 1);
    let t1 = best_seconds(&laws1, &d.s("out1"), 3);
    let t2 = best_seconds(&laws2, &d.s("out2"), 3);
    let ratio = t2 / t1;
    assert!(
        ratio < 2.8,
        "입력 2배에 시간이 {ratio:.2}배({t1:.3}s → {t2:.3}s): 선형이면 약 2배여야 함 (#70)"
    );
}
