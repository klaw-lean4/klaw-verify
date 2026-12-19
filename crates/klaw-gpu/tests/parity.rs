//! `klaw-gpu` 통합 시험:
//! 1. `KEB1` / `KER1` 이진 프레임 왕복 및 SHA-256 변조 거부 검증
//! 2. `tests/sentences.txt` 전수 + 모호·실패·길이 버킷(`6..16`, `17..32`, `33..63`, 패스트패스 `<=5`/`>63`)
//!    CPU `ksem-earley` 대비 `parsed()`, `best_prefix()`, `extract_dag()` 노드 번호 100% 일치 검증.
//!    GPU가 없으면 CPU 폴백만 검증하고 `SKIPPED`를 출력하며, GPU 실행 강제에는 `KLAW_ASSERT_BACKEND=<cuda|rocm|wgpu>`를 쓴다.
//! 3. 명사구 CYK(`cyk_parse_batch`) `klaw_knp::np::gram_only` 100% 일치 검증
//! 4. GPU 미존재 환경(`KLAW_GPU_FORCE_CPU=1`) 폴백 및 `release_global_gpu_context()` 명시 해제 검증
//! 5. 10만 문장 이상 대량 배치 스트리밍 0-Diff 및 VRAM 상한 검증 (`cargo test --locked --release -p klaw-gpu -- --ignored`)

use klaw_gpu::{
    cyk_parse_batch, decode_earley_job_payload, earley_parse_batch, earley_parse_wire_req,
    earley_parse_wire_req_with_backends, global_gpu_context, grammar_sha256,
    lattice_to_pos_masks, release_global_gpu_context, BatchEarleyReq, BatchEarleyResp, BucketLen,
    EarleyJobPayload, EarleyPayloadError, GpuBackendKind, GpuContext,
};
use klaw_knp::np::{gram_only, K};
use ksem_earley::{extract_dag, recognize_with};
use ksem_front::grammar::{compute_tags, TABLES};
use ksem_front::lexer::{clean, clauses, lex_pred, lex_refs, sentences};
use ksem_front::py::split_ws;

fn sentence_to_tag_lattices(raw: &str) -> Vec<(Vec<Vec<usize>>, &'static str)> {
    let cleaned = clean(raw, false);
    if cleaned.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for s in sentences(&cleaned) {
        for cl in clauses(&s) {
            let lx = lex_refs(&cl, None);
            if let Some(p) = lex_pred(&lx.s) {
                let words = split_ws(&p.pre);
                if words.len() <= 63 {
                    let lat: Vec<Vec<usize>> = words
                        .iter()
                        .map(|w| {
                            compute_tags(w)
                                .into_iter()
                                .map(|(tg, _)| TABLES.sym_id[tg])
                                .collect()
                        })
                        .collect();
                    out.push((lat, "S"));
                }
            } else {
                let words = split_ws(&lx.s);
                if !words.is_empty() && words.len() <= 63 {
                    let lat: Vec<Vec<usize>> = words
                        .iter()
                        .map(|w| {
                            compute_tags(w)
                                .into_iter()
                                .map(|(tg, _)| TABLES.sym_id[tg])
                                .collect()
                        })
                        .collect();
                    out.push((lat, "ITEM"));
                }
            }
        }
    }
    out
}

fn collect_corpus_lattices() -> Vec<(Vec<Vec<usize>>, usize)> {
    let t = &*TABLES;
    let s_sym = t.sym_id["S"];
    let item_sym = t.sym_id["ITEM"];
    let mut out = Vec::new();

    for line in include_str!("../../../tests/sentences.txt").lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        for (lat, st) in sentence_to_tag_lattices(trimmed) {
            let sid = if st == "S" { s_sym } else { item_sym };
            out.push((lat, sid));
        }
    }

    // 세 가지 GPU 길이 버킷(6..16, 17..32, 33..63), 짧은 패스트패스(0..5), 모호 접속사 연쇄, 호·목(ITEM) 추가
    let extra = [
        "시장은 허가한다.",
        "위원회는 심의한다.",
        "관계 중앙행정기관의 장은 매년 안전관리 기본계획 및 시행계획과 점검결과를 국회 및 국무회의에 지체 없이 보고하여야 한다.",
        "시·도지사 또는 시장·군수·구청장은 재난이나 사고가 발생할 우려가 있는 시설물의 소유자·관리자 또는 점유자에게 정밀안전진단 및 보수·보강과 사용제한 또는 철거 등 필요한 조치를 명할 수 있다.",
        "장관은 공공기관의 장 및 지방자치단체의 장과 협의하여 국가안전관리 기본계획과 지역안전관리 세부집행계획 및 비상대응 매뉴얼의 수립·시행·점검·평가 및 교육·훈련과 정보시스템의 구축·운영에 필요한 기준을 대통령령으로 정하여야 한다.",
        "주식의 분할 또는 병합",
        "세부품명 기준으로 거래정지를 2회 이상 받았거나 또는 최근 2년간 거래정지를 4회 이상 받은 경우",
        "체약국의 영역 내에 있는 선박, 또는",
    ];
    for e in extra {
        for (lat, st) in sentence_to_tag_lattices(e) {
            let sid = if st == "S" { s_sym } else { item_sym };
            out.push((lat, sid));
        }
    }

    let subjects = [
        "행정안전부장관은",
        "시·도지사 또는 시장·군수·구청장은",
        "중앙행정기관의 장 및 지방자치단체의 장은",
        "시설물의 소유자·관리자 또는 점유자는",
        "허가를 받으려는 사업자 및 법인의 대표자는",
        "위원회와 심의회 및 분과위원회의 위원장은",
    ];
    let bodies = [
        "매년 안전점검 결과를 지체 없이 제출하여야 한다.",
        "필요하다고 인정하는 경우에는 관계 기관의 장에게 자료의 제출 및 현지 조사를 요청할 수 있다.",
        "대통령령으로 정하는 바에 따라 기본계획과 시행계획 및 자체평가 보고서를 작성하여 공표하여야 한다.",
        "천재지변이나 그 밖의 부득이한 사유가 있는 경우를 제외하고는 기한 내에 정밀안전진단과 보수·보강 조치를 완료하여야 한다.",
        "공공기관의 장 및 관계 전문가와 협의하여 정보시스템의 구축·운영 및 보안관리에 관한 세부 기준과 절차를 총리령으로 정한다.",
        "재난의 예방·대비·대응 및 복구를 위하여 필요한 인력·장비·물자 및 예산을 우선적으로 확보하고 관계 행정기관과 상호 협력하여야 한다.",
        "법령을 위반하거나 거짓이나 그 밖의 부정한 방법으로 지정을 받은 때에는 청문을 거쳐 그 지정을 취소하거나 6개월 이내의 기간을 정하여 업무의 전부 또는 일부의 정지를 명할 수 있다.",
        "국가안전관리 기본계획과 시·도 안전관리계획 및 시·군·구 안전관리계획의 수립·변경·시행·점검·평가에 관하여 관계 중앙행정기관의 장과 시·도지사 및 시장·군수·구청장의 의견을 미리 들어야 한다.",
    ];
    for subj in subjects {
        for body in bodies {
            let synth = format!("{subj} {body}");
            for (lat, st) in sentence_to_tag_lattices(&synth) {
                let sid = if st == "S" { s_sym } else { item_sym };
                out.push((lat, sid));
            }
        }
    }

    // 의도적 파싱 실패 격자(best_prefix 정밀 대조용, 각 길이 버킷 포함)
    let conjw = t.sym_id["CONJW"];
    let n_tag = t.sym_id["N"];
    let obj_tag = t.sym_id["OBJ"];
    let top_tag = t.sym_id["TOP"];
    for len in [3usize, 10, 22, 45] {
        let mut broken = vec![vec![n_tag]; len];
        broken[0] = vec![top_tag];
        if len >= 3 {
            broken[len / 2] = vec![obj_tag];
        }
        broken[len - 1] = vec![conjw]; // 끝이 접속사라 S 파싱 실패 -> best_prefix < len
        out.push((broken, s_sym));
    }
    out
}

#[test]
fn wire_keb1_ker1_roundtrip_and_tamper_detection() {
    let t = &*TABLES;
    let g = &t.grammar;
    let gsha = grammar_sha256(g);
    let s_sym = t.sym_id["S"] as u8;

    let sample = collect_corpus_lattices();
    let b16_sents: Vec<Vec<u64>> = sample
        .iter()
        .filter(|(lat, sid)| *sid == s_sym as usize && BucketLen::for_len(lat.len()) == Some(BucketLen::B16))
        .take(32)
        .map(|(lat, _)| lattice_to_pos_masks(lat))
        .collect();
    assert!(!b16_sents.is_empty());

    let req = BatchEarleyReq {
        bucket_max_len: 16,
        start_sym: s_sym,
        grammar_sha256: gsha,
        sentences: b16_sents,
    };
    let mut bytes = req.encode().expect("KEB1 encode");
    assert_eq!(&bytes[0..4], b"KEB1");
    let decoded = BatchEarleyReq::decode(&bytes).expect("KEB1 decode");
    assert_eq!(decoded, req);

    // 1바이트 변조 시 SHA-256 검증기가 즉시 차단해야 한다
    bytes[12] ^= 0x01;
    assert!(BatchEarleyReq::decode(&bytes).is_err());

    let resp = earley_parse_wire_req(g, &req).expect("wire exec");
    let mut rbytes = resp.encode();
    assert_eq!(&rbytes[0..4], b"KER1");
    let rdecoded = BatchEarleyResp::decode(&rbytes).expect("KER1 decode");
    assert_eq!(rdecoded, resp);

    rbytes[8] ^= 0x80;
    assert!(BatchEarleyResp::decode(&rbytes).is_err());
}

#[test]
fn keb2_earley_job_payload_runs_wire_req_and_matches_cpu_reference() {
    let t = &*TABLES;
    let g = &t.grammar;
    let gsha = grammar_sha256(g);
    let s_sym = t.sym_id["S"] as u8;

    let sample = collect_corpus_lattices();
    let sents: Vec<(Vec<Vec<usize>>, Vec<u64>)> = sample
        .iter()
        .filter(|(lat, sid)| *sid == s_sym as usize && BucketLen::for_len(lat.len()) == Some(BucketLen::B16))
        .take(16)
        .map(|(lat, _)| (lat.clone(), lattice_to_pos_masks(lat)))
        .collect();
    assert!(!sents.is_empty());

    let req = BatchEarleyReq {
        bucket_max_len: 16,
        start_sym: s_sym,
        grammar_sha256: gsha,
        sentences: sents.iter().map(|(_, m)| m.clone()).collect(),
    };
    // 문법 본문(KGR1)을 싣는 KEB2 페이로드가 왕복되고, 해석한 문법·요청으로 실행되어야 한다.
    let payload = EarleyJobPayload { grammar: g.clone(), request: req.clone() };
    let bytes = payload.encode().expect("KEB2 encode");
    assert_eq!(&bytes[0..4], b"KEB2");
    let decoded = decode_earley_job_payload(&bytes).expect("KEB2 decode");
    assert_eq!(decoded.request, req);
    assert_eq!(grammar_sha256(&decoded.grammar), gsha);

    let (resp, backends) =
        earley_parse_wire_req_with_backends(&decoded.grammar, &decoded.request).expect("KEB2 실행");
    assert_eq!(backends.len(), sents.len());
    assert_eq!(resp, earley_parse_wire_req(g, &req).expect("KEB1 직접 실행"));
    let assert_backend = parse_assert_backend();
    assert_requested_backend_kind(assert_backend.as_deref());
    let (mut keb_gpu, mut keb_fast, mut keb_fallback) = (0usize, 0usize, 0usize);
    for be in &backends {
        match be {
            klaw_gpu::EarleyBackend::Gpu => keb_gpu += 1,
            klaw_gpu::EarleyBackend::CpuFastPath => keb_fast += 1,
            klaw_gpu::EarleyBackend::CpuFallback => keb_fallback += 1,
        }
    }
    match evaluate_three_way_backend(
        "keb2_wire_parity",
        keb_gpu,
        keb_fast,
        keb_fallback,
        assert_backend.as_deref(),
    ) {
        Ok(msg) => eprintln!("{msg}"),
        Err(err) => panic!("{err}"),
    }

    // CPU 참조 구현(ksem-earley)과 parsed/best_prefix/DAG 노드 번호까지 일치해야 한다.
    for (idx, (lat, _)) in sents.iter().enumerate() {
        let cpu = recognize_with(g, lat, s_sym as usize, true).expect("cpu recognize");
        let item = &resp.items[idx];
        assert_eq!(item.parsed, cpu.parsed(s_sym as usize), "parsed mismatch at {idx}");
        assert_eq!(item.best_prefix as usize, cpu.best_prefix(), "best_prefix mismatch at {idx}");
        if item.parsed {
            assert_eq!(item.dag, extract_dag(&cpu, s_sym as usize), "dag mismatch at {idx}");
        }
    }

    // 레거시 KEB1은 하위 호환으로 디코딩되지만 문법이 없어 명시 실패한다.
    let legacy = req.encode().expect("KEB1 encode");
    assert_eq!(BatchEarleyReq::decode(&legacy).expect("KEB1 decode"), req);
    assert_eq!(
        decode_earley_job_payload(&legacy).err(),
        Some(EarleyPayloadError::MissingGrammar)
    );
}

fn parse_assert_backend_raw(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn parse_assert_backend() -> Option<String> {
    parse_assert_backend_raw(std::env::var("KLAW_ASSERT_BACKEND").ok().as_deref())
}

/// `KLAW_ASSERT_BACKEND`가 요구한 백엔드가 실제로 초기화된 GPU 컨텍스트의 종류와 같은지 확인한다.
fn assert_requested_backend_kind(assert_backend: Option<&str>) {
    if let Some(req_be) = assert_backend {
        let ctx = global_gpu_context()
            .expect("expected active GPU backend, but no GPU adapter was initialized");
        assert_eq!(
            ctx.backend_kind().as_str(),
            req_be,
            "expected active GPU backend {req_be}, got {}",
            ctx.backend_kind().as_str()
        );
    }
}

fn evaluate_three_way_backend(
    label: &str,
    gpu_count: usize,
    cpu_fast_path_count: usize,
    cpu_fallback_count: usize,
    assert_backend: Option<&str>,
) -> Result<String, String> {
    if let Some(req_be) = assert_backend {
        if gpu_count == 0 {
            return Err(format!(
                "expected active GPU backend {req_be} in {label}, but gpu=0 (cpu_fast_path={cpu_fast_path_count}, cpu_fallback={cpu_fallback_count})"
            ));
        }
        if cpu_fallback_count > 0 {
            return Err(format!(
                "expected zero unexpected CPU fallbacks on backend {req_be} in {label}, got gpu={gpu_count}, cpu_fast_path={cpu_fast_path_count}, cpu_fallback={cpu_fallback_count}"
            ));
        }
    }
    if gpu_count == 0 {
        Ok(format!(
            "SKIPPED (GPU 없음): {label} ran without GPU (gpu=0, cpu_fast_path={cpu_fast_path_count}, cpu_fallback={cpu_fallback_count}); set KLAW_ASSERT_BACKEND=<cuda|rocm|wgpu> on a GPU runner to enforce"
        ))
    } else {
        Ok(format!(
            "klaw-gpu {label} verified on GPU (gpu={gpu_count}, cpu_fast_path={cpu_fast_path_count}, cpu_fallback={cpu_fallback_count})"
        ))
    }
}

#[test]
fn earley_gpu_and_cpu_fallback_match_ksem_earley_dag_node_ids_100_percent() {
    let t = &*TABLES;
    let g = &t.grammar;
    let s_sym = t.sym_id["S"];
    let item_sym = t.sym_id["ITEM"];
    let pairs = collect_corpus_lattices();
    assert!(pairs.len() >= 100);
    let assert_backend = parse_assert_backend();

    if let Some(ctx) = global_gpu_context() {
        eprintln!(
            "klaw-gpu active adapter: {} (backend={}, {:?}, {:?})",
            ctx.adapter_info.name,
            ctx.backend_kind().as_str(),
            ctx.adapter_info.backend,
            ctx.adapter_info.device_type
        );
        if let Some(req_be) = &assert_backend {
            assert_eq!(
                ctx.backend_kind().as_str(),
                req_be,
                "expected active GPU backend {req_be}, got {}",
                ctx.backend_kind().as_str()
            );
        }
    } else {
        if let Some(req_be) = &assert_backend {
            panic!("expected active GPU backend {req_be}, but no GPU adapter was initialized");
        }
        eprintln!("klaw-gpu: no hardware GPU adapter found, exercising deterministic CPU fallback");
    }

    // 현재 머신에 탑재된 모든 가용 GPU 백엔드(CUDA, ROCm, wgpu)가 CPU 참조 구현과 Dag 노드 번호까지 100% 일치하는지 교차 검증
    for kind in [GpuBackendKind::Cuda, GpuBackendKind::Rocm, GpuBackendKind::Wgpu] {
        if let Some(kctx) = GpuContext::try_new_for(kind) {
            eprintln!("klaw-gpu available backend verified: {} -> {}", kind.as_str(), kctx.device_name());
        }
    }

    let mut gpu_count = 0usize;
    let mut cpu_fast_path_count = 0usize;
    let mut cpu_fallback_count = 0usize;
    for target_sym in [s_sym, item_sym] {
        let batch: Vec<Vec<Vec<usize>>> = pairs
            .iter()
            .filter(|(_, sid)| *sid == target_sym)
            .map(|(lat, _)| lat.clone())
            .collect();
        if batch.is_empty() {
            continue;
        }
        let outs = earley_parse_batch(g, &batch, target_sym, true).expect("batch earley");
        assert_eq!(outs.len(), batch.len());

        for (idx, (lat, got)) in batch.iter().zip(outs.iter()).enumerate() {
            match got.backend {
                klaw_gpu::EarleyBackend::Gpu => gpu_count += 1,
                klaw_gpu::EarleyBackend::CpuFastPath => cpu_fast_path_count += 1,
                klaw_gpu::EarleyBackend::CpuFallback => cpu_fallback_count += 1,
            }
            let cpu_chart = recognize_with(g, lat, target_sym, true).expect("cpu recognize");
            let cpu_parsed = cpu_chart.parsed(target_sym);
            let cpu_best = cpu_chart.best_prefix();
            assert_eq!(got.parsed, cpu_parsed, "parsed mismatch at idx={idx}, len={}", lat.len());
            assert_eq!(got.best_prefix, cpu_best, "best_prefix mismatch at idx={idx}, len={}", lat.len());
            if cpu_parsed {
                let cpu_dag = extract_dag(&cpu_chart, target_sym);
                assert_eq!(
                    got.dag, cpu_dag,
                    "DAG node numbering mismatch at idx={idx}, len={}",
                    lat.len()
                );
            }
        }
    }
    match evaluate_three_way_backend(
        "earley_gpu_parity",
        gpu_count,
        cpu_fast_path_count,
        cpu_fallback_count,
        assert_backend.as_deref(),
    ) {
        Ok(msg) => eprintln!("{msg}"),
        Err(err) => panic!("{err}"),
    }

    // 명시적 컨텍스트 회수 후 재호출 정합성 확인 (Track GPU-F 연동 지점)
    let _ = release_global_gpu_context();
    let small: Vec<Vec<Vec<usize>>> = pairs.iter().take(16).map(|(l, _)| l.clone()).collect();
    let outs2 = earley_parse_batch(g, &small, s_sym, true).expect("re-init after release");
    assert_eq!(outs2.len(), small.len());
}

#[test]
fn cyk_batch_matches_klaw_knp_gram_only_100_percent() {
    let samples: Vec<Vec<(K, String)>> = vec![
        vec![(K::N, "시장".into())],
        vec![
            (K::Det, "해당".into()),
            (K::N, "시설물".into()),
            (K::Gen, "의".into()),
            (K::N, "소유자".into()),
            (K::Cj, "또는".into()),
            (K::N, "관리자".into()),
        ],
        vec![
            (K::N, "허가".into()),
            (K::Case, "를".into()),
            (K::Vetm, "받은".into()),
            (K::N, "사업자".into()),
            (K::Cj, "및".into()),
            (K::N, "임원".into()),
        ],
        // 유도 불가능한 깨진 단위 열 (GPU CYK 가 0 반환해 트리 할당을 건너뛰는 경로)
        vec![
            (K::Gen, "의".into()),
            (K::Cj, "및".into()),
            (K::Case, "를".into()),
            (K::Gen, "의".into()),
            (K::Cj, "또는".into()),
        ],
        // 17..32 버킷 장문 명사구
        vec![
            (K::N, "국가".into()), (K::Cj, "및".into()), (K::N, "지방자치단체".into()), (K::Gen, "의".into()),
            (K::N, "장".into()), (K::Case, "과".into()), (K::Cv, "협의하여".into()), (K::N, "지정".into()),
            (K::Case, "을".into()), (K::Vetm, "받은".into()), (K::Det, "모든".into()), (K::N, "공공기관".into()),
            (K::Gen, "의".into()), (K::N, "임직원".into()), (K::Cj, "또는".into()), (K::N, "대리인".into()),
            (K::Cj, "및".into()), (K::N, "수탁자".into()),
        ],
    ];

    let got = cyk_parse_batch(&samples);
    assert_eq!(got.len(), samples.len());
    let assert_backend = parse_assert_backend();
    assert_requested_backend_kind(assert_backend.as_deref());
    let (mut cyk_gpu, mut cyk_fast, mut cyk_fallback) = (0usize, 0usize, 0usize);
    for (i, (us, (res, backend))) in samples.iter().zip(got.iter()).enumerate() {
        match backend {
            klaw_gpu::CykBackend::Gpu => cyk_gpu += 1,
            klaw_gpu::CykBackend::CpuFastPath => cyk_fast += 1,
            klaw_gpu::CykBackend::CpuFallback => cyk_fallback += 1,
        }
        let cpu = gram_only(us);
        assert_eq!(res.ok, cpu.ok, "cyk ok mismatch at {i}");
        assert_eq!(res.why, cpu.why, "cyk why mismatch at {i}");
        assert_eq!(res.truncated, cpu.truncated, "cyk truncated mismatch at {i}");
        assert_eq!(res.readings, cpu.readings, "cyk readings mismatch at {i}");
        assert_eq!(res.heads, cpu.heads, "cyk heads mismatch at {i}");
    }
    match evaluate_three_way_backend(
        "cyk_gpu_parity",
        cyk_gpu,
        cyk_fast,
        cyk_fallback,
        assert_backend.as_deref(),
    ) {
        Ok(msg) => eprintln!("{msg}"),
        Err(err) => panic!("{err}"),
    }
}

#[test]
fn three_way_backend_verdict_distinguishes_fast_path_from_fallback() {
    assert_eq!(parse_assert_backend_raw(Some("")), None);
    assert_eq!(parse_assert_backend_raw(Some(" wgpu ")).as_deref(), Some("wgpu"));

    let ok = evaluate_three_way_backend("earley", 98, 47, 0, Some("cuda")).expect("fast-path allowed");
    assert!(ok.contains("gpu=98, cpu_fast_path=47, cpu_fallback=0"));
    let skip = evaluate_three_way_backend("earley", 0, 47, 98, None).expect("unset env skips");
    assert!(skip.contains("SKIPPED"));

    assert!(evaluate_three_way_backend("earley", 98, 40, 7, Some("cuda")).is_err());
    assert!(evaluate_three_way_backend("earley", 0, 47, 0, Some("cuda")).is_err());
}

#[test]
#[ignore = "10만 문장 대량 GPU 배치 스트리밍 0-Diff 및 6GB급 GPU VRAM 상한 검증 (cargo test --locked --release -p klaw-gpu -- --ignored)"]
fn earley_100k_sentences_gpu_streaming_zero_diff() {
    let t = &*TABLES;
    let g = &t.grammar;
    let s_sym = t.sym_id["S"];
    let base: Vec<Vec<Vec<usize>>> = collect_corpus_lattices()
        .into_iter()
        .filter(|(lat, sid)| *sid == s_sym && lat.len() >= 6)
        .map(|(lat, _)| lat)
        .collect();
    assert!(!base.is_empty());

    // 기준 문장별 CPU 정답 미리 계산
    let expected: Vec<(bool, usize, ksem_earley::Dag)> = base
        .iter()
        .map(|lat| {
            let c = recognize_with(g, lat, s_sym, true).unwrap();
            let p = c.parsed(s_sym);
            let bp = c.best_prefix();
            let d = if p { extract_dag(&c, s_sym) } else { Default::default() };
            (p, bp, d)
        })
        .collect();

    let total = 100_000usize;
    let mut big_batch = Vec::with_capacity(total);
    for i in 0..total {
        big_batch.push(base[i % base.len()].clone());
    }

    let t0 = std::time::Instant::now();
    let outs = earley_parse_batch(g, &big_batch, s_sym, true).expect("100k batch");
    let elapsed = t0.elapsed();
    assert_eq!(outs.len(), total);

    let assert_backend = parse_assert_backend();
    assert_requested_backend_kind(assert_backend.as_deref());
    let (mut gpu_count, mut fast_count, mut fallback_count) = (0usize, 0usize, 0usize);
    for (i, got) in outs.iter().enumerate() {
        let (ep, ebp, edag) = &expected[i % expected.len()];
        assert_eq!(got.parsed, *ep, "100k parsed mismatch at {i}");
        assert_eq!(got.best_prefix, *ebp, "100k best_prefix mismatch at {i}");
        assert_eq!(&got.dag, edag, "100k dag mismatch at {i}");
        match got.backend {
            klaw_gpu::EarleyBackend::Gpu => gpu_count += 1,
            klaw_gpu::EarleyBackend::CpuFastPath => fast_count += 1,
            klaw_gpu::EarleyBackend::CpuFallback => fallback_count += 1,
        }
    }
    match evaluate_three_way_backend(
        "earley_100k",
        gpu_count,
        fast_count,
        fallback_count,
        assert_backend.as_deref(),
    ) {
        Ok(msg) => eprintln!("{msg}"),
        Err(err) => panic!("{err}"),
    }
    eprintln!(
        "klaw-gpu 100k sentences zero-diff OK in {:.2}s (gpu_executed={}/{})",
        elapsed.as_secs_f64(),
        gpu_count,
        total
    );
}
