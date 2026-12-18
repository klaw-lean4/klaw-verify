//! 명령행 인자와 입력 목록 파일의 경계 (#765).
//!
//! 예전에는 `run`·`all` 이 인덱스로 다음 값을 꺼내다 값이 없으면 패닉(종료 코드 101)했고,
//! `--out --no-lean` 은 `--no-lean` 을 출력 경로로 흡수했으며, 중복 옵션은 마지막 값이 조용히 이겼다.
//! 여기서는 그 셋을 모두 명시 오류(종료 코드 2)로 바꾼다.

use std::path::Path;

pub const USAGE: &str = "쓰임: klaw-tables all|run|amend|deleg|quorum|hours|surch|limit|trty --laws LAWS.jsonl --out OUT [--no-lean] [--jobs N]";

/// 스레드 풀에 넘길 수 있는 최대 작업자 수. 이보다 큰 값은 만들기 전에 거부한다.
pub const MAX_JOBS: usize = 1024;

/// 쓰임 오류. `klaw-tables: <사유>` 와 쓰임을 표준오류에 찍고 2 로 끝난다.
pub fn usage(msg: &str) -> ! {
    eprintln!("klaw-tables: {msg}");
    eprintln!("{USAGE}");
    std::process::exit(2);
}

/// 옵션 하나의 값을 꺼낸다. 값이 없거나 다음 인자가 다른 옵션이면 흡수하지 않고 명시 오류다.
pub fn value(argv: &[String], i: &mut usize, flag: &str) -> String {
    match argv.get(*i + 1) {
        None => usage(&format!("{flag} 값이 없습니다")),
        Some(v) if v.starts_with("--") => {
            usage(&format!("{flag} 값이 없습니다 ({v} 는 옵션입니다)"))
        }
        Some(v) => {
            *i += 1;
            v.clone()
        }
    }
}

/// 같은 옵션이 두 번 나오면 명시 오류다(예전에는 마지막 값이 조용히 이겼다).
pub fn set_once<T>(slot: &mut Option<T>, flag: &str, v: T) {
    if slot.is_some() {
        usage(&format!("중복된 옵션입니다: {flag}"));
    }
    *slot = Some(v);
}

/// 값을 받지 않는 참거짓 옵션(`--no-lean`). 두 번 나오면 명시 오류다 (#822).
pub fn flag_once(seen: &mut bool, flag: &str, slot: &mut bool) {
    if *seen {
        usage(&format!("중복된 옵션입니다: {flag}"));
    }
    *seen = true;
    *slot = true;
}

/// `--jobs`: 0 은 자동(스레드 풀을 만들지 않음), 1..=`MAX_JOBS` 는 그 수, 그 밖은 명시 오류.
pub fn jobs(v: &str) -> usize {
    match v.parse::<usize>() {
        Ok(n) if n <= MAX_JOBS => n,
        Ok(n) => usage(&format!(
            "--jobs {n} 이 너무 큽니다 (0=자동, 1..={MAX_JOBS})"
        )),
        Err(_) => usage(&format!(
            "--jobs 값이 0 이상의 정수가 아닙니다: {v:?} (0=자동, 1..={MAX_JOBS})"
        )),
    }
}

/// `--jobs` 로 준 작업자 수의 스레드 풀을 만든다. 만들지 못하면 패닉이 아니라 명시 오류다.
pub fn init_pool(jobs: usize) {
    if jobs == 0 {
        return;
    }
    if let Err(e) = rayon::ThreadPoolBuilder::new()
        .num_threads(jobs)
        .build_global()
    {
        eprintln!("klaw-tables: --jobs {jobs} 로 스레드 풀을 만들지 못했습니다: {e}");
        std::process::exit(2);
    }
}

/// 기준일(`--date`·`--hours-date`). 빈 값은 "기준일 없음", 그 밖에는 실제 달력 날짜 `YYYYMMDD` 만 받는다.
pub fn date(v: &str, flag: &str) -> String {
    if let Err(e) = check_date(v) {
        usage(&format!("{flag} 값이 올바른 날짜가 아닙니다: {v:?} ({e})"));
    }
    v.to_string()
}

pub fn check_date(v: &str) -> Result<(), String> {
    if v.is_empty() {
        return Ok(());
    }
    let b = v.as_bytes();
    if b.len() != 8 || !b.iter().all(|c| c.is_ascii_digit()) {
        return Err("YYYYMMDD 여덟 자리 숫자여야 합니다".to_string());
    }
    let num = |r: std::ops::Range<usize>| v[r].parse::<u32>().unwrap_or(0);
    let (y, m, d) = (num(0..4), num(4..6), num(6..8));
    // `00000229` 같은 연도 0 은 달력에 없다. 예전에는 윤년 계산이 0 을 윤년으로 보아 통과했다 (#822).
    if y == 0 {
        return Err("연도가 0 입니다 (0000 은 달력에 없습니다)".to_string());
    }
    if !(1..=12).contains(&m) {
        return Err("달이 1..12 밖입니다".to_string());
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if leap {
                29
            } else {
                28
            }
        }
    };
    if !(1..=days).contains(&d) {
        return Err(format!("{m}월에 없는 날입니다"));
    }
    Ok(())
}

/// `--files-list` 목록 파일. 없거나 디렉터리이거나 읽지 못하면 명시 오류다(예전에는 빈 목록으로 성공했다).
/// BOM·`\r`·빈 줄은 걷어내지만 **경로 앞뒤 공백은 그대로 둔다**(공백으로 시작·끝나는 실제 경로를 바꿨다, #822).
/// FIFO·소켓 같은 정규 파일이 아닌 입력은 읽다 멈추므로 받지 않는다 (#822).
pub fn read_files_list(path: &str) -> Result<Vec<String>, String> {
    let p = Path::new(path);
    let meta =
        std::fs::metadata(p).map_err(|e| format!("--files-list {path} 를 볼 수 없습니다: {e}"))?;
    if meta.is_dir() {
        return Err(format!(
            "--files-list {path} 는 디렉터리입니다 (파일 목록이어야 합니다)"
        ));
    }
    if !meta.is_file() {
        return Err(format!(
            "--files-list {path} 는 정규 파일이 아닙니다 (FIFO·장치 파일은 읽다 멈출 수 있습니다)"
        ));
    }
    let s = std::fs::read_to_string(p)
        .map_err(|e| format!("--files-list {path} 를 읽지 못했습니다: {e}"))?;
    Ok(parse_files_list(&s))
}

pub fn parse_files_list(s: &str) -> Vec<String> {
    s.lines()
        .map(|ln| ln.strip_suffix('\r').unwrap_or(ln))
        .map(|ln| ln.strip_prefix('\u{feff}').unwrap_or(ln))
        // 빈 줄만 건진다. 공백만 있는 줄은 경로가 아니므로 버리고, 그 밖의 앞뒤 공백은 경로의 일부다.
        .filter(|ln| !ln.trim().is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_checked_against_the_calendar() {
        for ok in ["", "20260101", "20240229", "20251231"] {
            assert!(check_date(ok).is_ok(), "{ok}");
        }
        for bad in [
            "2026-13-45",
            "20261301",
            "20260230",
            "20250229",
            "2026",
            "202601011",
            "쓰레기",
            "2026 0101",
        ] {
            assert!(check_date(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn files_list_drops_bom_blank_lines_and_cr() {
        let s = "\u{feff}a.xml\r\n\n   \n  b.xml  \n";
        assert_eq!(
            parse_files_list(s),
            vec!["a.xml".to_string(), "  b.xml  ".to_string()]
        );
    }

    #[test]
    fn jobs_bound_range() {
        assert_eq!(jobs("0"), 0);
        assert_eq!(jobs("8"), 8);
        assert_eq!(jobs(&MAX_JOBS.to_string()), MAX_JOBS);
    }
}
