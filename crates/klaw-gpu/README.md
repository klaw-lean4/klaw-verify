# klaw-gpu

Earley 파싱, 명사구 CYK, 규범 SAT의 GPU 배치 커널과 CPU 폴백을 제공한다.

## 패리티 시험

`tests/parity.rs`와 `tests/norm_sat_parity.rs`는 GPU 결과와 CPU 참조 구현이
100% 일치하는지 검증한다. GPU가 없거나 `KLAW_GPU_FORCE_CPU=1` 로 실행하면 CPU 폴백
경로만 검증되며, `--nocapture` 출력에 실행 백엔드별 개수와 `SKIPPED (GPU 없음)`
메시지를 남긴다. 이 경우 GPU 커널 자체는 검증되지 않는다.

GPU 러너에서 실제 GPU 실행까지 검증하려면 `KLAW_ASSERT_BACKEND` 에 요구 백엔드를
지정한다. 강제 모드에서는 GPU 실행이 0건이거나 비정상 `CpuFallback` 전환이 1건이라도
있으면 시험이 실패하고, 실제 초기화된 GPU 컨텍스트의 백엔드 종류가 요구값과 다르면
`expected active GPU backend ...` 로 실패한다. 짧은 입력 등의 의도된 `CpuFastPath` 는
허용된다.

```sh
KLAW_ASSERT_BACKEND=<cuda|rocm|wgpu> cargo test --locked -p klaw-gpu -- --nocapture
```

10만 문장 대량 시험까지 포함하려면 `KLAW_ASSERT_BACKEND=<cuda|rocm|wgpu> cargo test --locked --release -p klaw-gpu -- --ignored --nocapture` 로 실행한다.
