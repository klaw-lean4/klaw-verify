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
    assert!(o.status.success(), "deleg 실패: status={:?} stderr={e}", o.status);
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
        write!(s, "{{\"no\":2,\"text\":\"② 세부 {k}\",\"deleted\":false,\"items\":[]}}").unwrap();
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
    assert_eq!(rows.len(), 12, "위임 문구 12건이 모두 레코드가 되어야 함: {line}");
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
            assert_eq!(rows[n]["verdict"].as_str().unwrap(), "misplaced", "문구 {i}: {line}");
            assert_eq!(rows[n]["grade"].as_str().unwrap(), "M", "문구 {i}");
        }
        assert_eq!(rows[n]["quote"].as_str().unwrap(), wphrase(i), "문구 순서 보존");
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
    assert!(rows_large.iter().any(|r| r["wit_loc"].as_str().unwrap().is_empty()));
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
        assert_eq!(r["verdict"].as_str().unwrap(), "exact", "전개된 대상에 문구가 있어야 함: {r}");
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
    s.push_str("{\"code\":2000,\"text\":\"제2조(인용) 가나다\",\"deleted\":false,\"paras\":[]}]}\n");
    s.push_str("{\"id\":\"C70S\",\"name\":\"가상시험법 시행령\",\"kind\":\"대통령령\",\"context\":false,\"articles\":[{\"code\":1000,\"text\":\"제1조(위임)\",\"deleted\":false,\"paras\":[");
    let mut quotes: Vec<String> = (0..16).map(|i| format!("대통령령으로 정하는 없음{i} 기준")).collect();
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
            assert_eq!(r["verdict"].as_str().unwrap(), "misplaced", "접미사 문구 {n}: {r}");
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
        write!(s, "{{\"code\":{},\"text\":\"제{k}조(내용) {body}\",\"deleted\":false,\"paras\":[]}}", k * 1000)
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
    assert_eq!(rows[0]["verdict"].as_str().unwrap(), "exact", "50개 전개는 정상 범위 그대로: {line}");
    assert_eq!(rows[0]["wit_loc"].as_str().unwrap(), "");
    for r in &rows[1..] {
        assert_eq!(r["verdict"].as_str().unwrap(), "misplaced", "상한 초과·역방향은 전개하지 않는다: {r}");
        assert_eq!(r["wit_loc"].as_str().unwrap(), "제30조", "증인은 상위 법령 제30조 unit");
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
        write!(s, "{{\"no\":{p},\"text\":\"{body}\",\"deleted\":false,\"items\":[]}}").unwrap();
    }
    s.push_str("]}]}\n");
    s.push_str("{\"id\":\"C70B\",\"name\":\"가상시험법 시행령\",\"kind\":\"대통령령\",\"context\":false,\"articles\":[{\"code\":1000,\"text\":\"제1조(위임)\",\"deleted\":false,\"paras\":[{\"no\":1,\"text\":\"법 제1조제1항부터 제60항까지에서 “대통령령으로 정하는 항기준”에 따른다. \",\"deleted\":false,\"items\":[]}]}]}\n");
    let d = Dir::new("para_cap");
    let laws = d.write("laws.jsonl", &s);
    let (line, rows, _e) = deleg(&d, &laws, "out");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["verdict"].as_str().unwrap(), "misplaced", "간극 59>50 은 전개하지 않는다: {line}");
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
        assert_eq!(r["wit_loc"].as_str().unwrap(), "", "모호한 일치는 증인 없음: {r}");
        assert_ne!(r["verdict"].as_str().unwrap(), "misplaced", "증인 없이는 misplaced 가 아니다: {r}");
    }
    assert!(
        !line.contains("articleRangeCapped"),
        "범위 상한과 무관한 입력에서는 통계가 없다: {line}"
    );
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
            write!(chunk, "법 제2조에서 “대통령령으로 정하는 기준{i}”에 따른다. ").unwrap();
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
    assert!(line1.contains("다른 위치 800"), "증인 검색이 일어나야 벤치가 유효하다: {line1}");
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
    assert!(!line1.contains("articleRangeCapped"), "상한 이내 범위만 써야 벤치가 유효하다: {line1}");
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
