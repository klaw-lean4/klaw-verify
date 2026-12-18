//! `klaw-g1-gate` CLI: `#388` Part 3 완료 게이트 G1 (8종 비국소 변이 바이트 0-Diff 검증기).

use klaw_g1_gate::run_g1_suite;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut work_dir: Option<PathBuf> = None;
    let mut as_json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--work-dir" => {
                if i + 1 >= args.len() {
                    eprintln!("klaw-g1-gate: --work-dir 인자에 경로가 필요합니다");
                    return ExitCode::from(2);
                }
                work_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--json" => {
                as_json = true;
                i += 1;
            }
            "-h" | "--help" => {
                eprintln!("usage: klaw-g1-gate [--work-dir <DIR>] [--json]");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("klaw-g1-gate: 알 수 없는 인자: {other}");
                return ExitCode::from(2);
            }
        }
    }

    let tmp_default = std::env::temp_dir().join(format!("klaw_g1_cli_{}", std::process::id()));
    let wdir = work_dir.clone().unwrap_or_else(|| tmp_default.clone());

    let res = run_g1_suite(&wdir);
    if work_dir.is_none() {
        let _ = std::fs::remove_dir_all(&tmp_default);
    }

    match res {
        Ok(rep) => {
            if as_json {
                match serde_json::to_string_pretty(&rep) {
                    Ok(s) => println!("{s}"),
                    Err(e) => {
                        eprintln!("klaw-g1-gate JSON 직렬화 실패: {e}");
                        return ExitCode::from(1);
                    }
                }
            } else {
                println!(
                    "G1 GATE: passed={}/{} all_zero_diff={} overall_speedup={}.{:03}x (incr={}us clean={}us)",
                    rep.passed_scenarios,
                    rep.total_scenarios,
                    rep.all_zero_diff,
                    rep.overall_speedup_milli / 1000,
                    rep.overall_speedup_milli % 1000,
                    rep.total_incremental_elapsed_us,
                    rep.total_clean_elapsed_us
                );
                for sc in &rep.scenarios {
                    println!(
                        "  - [{}] {} (files={}, resolve_hits={}, check_hits={}, sem_hits={}, jy_hits={}, speedup={}.{:03}x incr={}us clean={}us)",
                        if sc.zero_diff { "OK" } else { "FAIL" },
                        sc.id,
                        sc.files_compared,
                        sc.cache_hits.resolve_hits,
                        sc.cache_hits.check_compact_hits,
                        sc.cache_hits.sem_law_hits,
                        sc.cache_hits.junyong_edge_hits,
                        sc.speedup_milli / 1000,
                        sc.speedup_milli % 1000,
                        sc.incremental_elapsed_us,
                        sc.clean_elapsed_us
                    );
                }
            }
            if rep.all_zero_diff {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(e) => {
            eprintln!("klaw-g1-gate 실패: {e}");
            ExitCode::from(1)
        }
    }
}
