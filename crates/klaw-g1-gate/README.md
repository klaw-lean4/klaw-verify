# klaw-g1-gate — Part 3 Gate G1 비국소 변이 바이트 0-Diff 검증기

증분 캐시 파이프라인(`klaw-resolve`, `klaw-check`, `klaw-sem`, 준용 전파 및 다중 샤드 병합)이 예열된 영속 캐시를 재사용해 실행한 산출물과 캐시 없는 클린 실행의 전 산출물이 **바이트 단위로 100% 일치(`0-Diff`)**하는지 검증하는 게이트 크레이트입니다 (`klaw-lean4#388` Part 3 Gate G1).

런타임에 파이썬이나 LLM을 사용하지 않으며, 시나리오 중 하나라도 바이트 불일치가 발생하면 즉시 첫 불일치 파일·원인과 함께 비-0 종료 코드(`1`)로 실패합니다(`INV-03`, `INV-07`).

## 검증 시나리오 (8종)

| 시나리오 ID | 검증 대상 비국소·구조 변이 |
|---|---|
| `S1_article_edit` | 단일 조문 본문 수정 시 `sem` 조문 슬라이스(`art_sig`) 부분 재사용 및 타 법령 레코드 캐시 재사용 |
| `S2_article_add_delete` | 중간 조문 신설·말미 조문 삭제 및 범위 인용(`제1조부터 제4조까지`) `live_labels` 캐시 무효화 |
| `S3_rename_org_dot_fold` | 법령 개명, 지자체 `org` 변경(`byname_orgs` ↔ 빈 `org`), 가운뎃점(`·`/`ㆍ`/`・`) `fold_id` 충돌 해소 |
| `S4_junyong_target_edit` | 피준용 대상 조문 수정 시 호출 지점 준용 간선 재전파 및 전역 `serial` 재부여 |
| `S5_junyong_dst_expiry_meta` | 피준용 조항 만료 기한(`expired`) 및 호출 법령 위임 사슬(`chains`) 메타 변경 전파 |
| `S6_date_advance_future_flip` | 기준일(`--date`) 진행에 따른 `future` 해제 및 구조 결함 등급(`M` → `A`) 전환 |
| `S7_external_to_ok` | 코퍼스 밖 미해소 인용(`external` → `ok`) 신규 법령 편입 및 시행령 `delegationUnreceived` 해소 |
| `S8_ordin_multishard_merge` | 자치법규 다중 샤드(`p00`·`p01`) 교차 문맥 인용 및 요약·커버리지 비율 병합 |

## 빌드 및 사용법

```bash
# 빌드 및 단위·통합 시험
cargo build --locked --release -p klaw-g1-gate
cargo test --locked -p klaw-g1-gate

# 기본 요약 출력 실행 (임시 작업 디렉터리 자동 생성 및 정리)
target/release/klaw-g1-gate

# 작업 디렉터리 보존 및 JSON 리포트 출력
target/release/klaw-g1-gate --work-dir /tmp/klaw-g1-work --json
```

### CLI 옵션 ([`src/main.rs`](src/main.rs))

- `--work-dir <DIR>`: 시나리오별 예열·증분·클린 산출물을 기록하고 보존할 작업 디렉터리 (미지정 시 시스템 임시 디렉터리 아래 고유 폴더를 쓰고 종료 전 정리)
- `--json`: `G1SuiteReport`(`total_scenarios`, `passed_scenarios`, `all_zero_diff`, 시나리오별 `cache_hits` 및 소요 시간 마이크로초 계측 포함)를 pretty JSON으로 표준 출력에 기록
- `-h`, `--help`: 사용법 출력

알 수 없는 플래그나 `--work-dir` 값 누락은 종료 코드 `2`, 시나리오 불일치 또는 실행 실패는 종료 코드 `1`을 반환합니다.

## 라이브러리 인터페이스 ([`src/lib.rs`](src/lib.rs))

- `run_g1_suite(work_dir: &Path) -> Result<G1SuiteReport, String>`
- `G1SuiteReport`, `ScenarioVerdict`, `StageCacheCounters`, `speedup_milli`

> 참고: `ScenarioVerdict::speedup_milli`와 `overall_speedup_milli`는 합성 소형 코퍼스에서의 시간 비율 계측값이며, 실코퍼스 증분 배수 게이트 판정은 실코퍼스 측정으로만 수행합니다.

## 환경변수

`klaw-g1-gate` 자체는 런타임 환경변수를 읽지 않습니다(`std::env::temp_dir()` 기본 임시 경로만 표준 라이브러리 규약대로 사용).

## 검증

```bash
cargo test --locked -p klaw-g1-gate
bash scripts/check.sh
```

관련 워크스페이스 검증 계약은 [`../../SPEC.md`](../../SPEC.md)를 참조하세요.
