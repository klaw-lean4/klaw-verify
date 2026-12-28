# klaw-sem

문장층 단계(`stage_sem`) 전체를 오케스트레이션하는 순수 Rust 크레이트입니다 (`klaw-lean4#180`).
문장 분석은 `klaw-parser` 의 `ksem-front`·`klaw-knp`, 레코드 추출과 통계는 [`crates/klaw-rec`](../klaw-rec/README.md) 를 직접 링크해 법령 단위로 묶고, 위임 사슬(`chains`), 준용 전파(`propagate_junyong`), 벌칙 대상(`penalty_targets`), 커버리지(`coverage.json`)를 결정적으로 생성합니다. 파이프라인에 파이썬이나 LLM 은 없습니다.

## 옮긴 것 (구 파이썬 대비 매핑 기록)

| 구 파이썬 (퇴역) | Rust 구현 |
|---|---|
| `sem_law(law)`: 조·항·호·목을 문장 파서에 보내는 순서·조건, `put(...)` 열쇠 순서, 호·목의 `ok`·`text` | `src/sem.rs` `sem_law` |
| `_worker`: `sem/<id>.jsonl` 캐시(첫 줄 `_meta`, sha256 + VERSION 비교, `.tmp` 뒤 원자 교체), volatile(`future` 조 포함) 법령 비캐시 처리 | `src/sem.rs` `worker` |
| `run_sem.absorb`: 통계 합치기(`total`), 샤드 줄(norm → qty → def → dl), `typing_all`, `errors`, 캐시 재사용 수 | `src/main.rs` `cmd_run`, `src/total.rs` |
| `coverage(total, errors)` | `src/total.rs` `coverage` |
| `delegation_chains(laws, refs)` + `dominators`·`dominated_by` | `src/chains.rs` |
| `propagate_junyong(laws, junyong, out, chains)` + `sccs` | `src/junyong.rs` |
| `penalty_targets(sem_dir, laws)` (`klaw-lean4#141`) | `src/penalty.rs` |
| 문장층 버전 해시 계산 | `src/lib.rs` `version_from_dir` |

`propagate_junyong` 이 하는 일(바꾸는 것): ① `OUT/shards/norm-NN.jsonl` 끝에 옮긴 규범을 덧붙인다(`idx` 는 10,000,001 부터,
`junyong_from` 을 붙임). ② 실제 일어난 치환을 `OUT/junyong_audit.jsonl` 에 쓴다(없으면 파일을 건드리지 않아 예전 파일이 남음,
파이썬과 같음). ③ 옮긴 수를 돌려준다(`[5b junyong]` 출력). 그 밖의 상태는 바꾸지 않는다.

옮긴 규범의 `art`·`para`·`item`·`mok` 은 간선의 `src` 가 지정한 단위로 맞춥니다(#639). 피준용 조문이 호를
`fold_items` 로 접은 경우 접힌 줄마다 피준용 호 번호가 `item` 으로 들어오는데, `src_item` 이 0 이면 그것을 그대로
두지 않고 0 으로 되돌려 없는 호 좌표가 생기지 않게 합니다. 옮긴 줄의 원래 호·목 좌표는 `junyong_from` 의
`row_item`·`row_mok` 에 남깁니다.

옮긴 규범은 모든 간선을 다 돈 뒤에 한 번에 샤드에 씁니다. 도중에 오류가 나면 이미 덧붙인 샤드를 원래 길이로
되돌리고 감사 기록도 건드리지 않아, 이번 실행이 덧붙인 규범도 쓰다 만 감사 기록도 남지 않습니다(#760).

## 침묵 통과를 막는 경계 (#760)

- **인자**: 명령마다 받는 옵션표(`RUN_OPTS`·`ORD_DELEG_OPTS`·`CHAINS_OPTS`·`PENALTY_OPTS`·`VERSION_OPTS`)가 있습니다.
  표에 없는 옵션, 같은 옵션 두 번, 값 자리에 온 옵션(`--laws --out o`), 값 없는 옵션은 모두 종료 코드 2 입니다.
  `--version`↔`--ksem-dir`, `--chains`↔`--refs` 는 함께 쓸 수 없고, `--jobs` 스레드풀 생성 실패도 종료 코드 2 입니다.
  `--window` 는 1 이상 64비트 정수여야 하고, 배치 `Vec` 선할당은 4096 까지입니다.
- **법령 입력**: `klaw-xml parse` 의 `{"file","law":null,"err"}` 줄은 `law: null` 오류 줄로 세어 경고하고, 읽은 법령이
  하나도 없으면 실패합니다(`laws.jsonl` 오타·전건 파싱 실패가 빈 산출물로 성공하지 않음). `law` 가 객체로 함께 있는
  감싸기 줄은 `law` 를 꺼내 씁니다. 법령 id 는 파일 이름이 되므로 `..`·경로 구분자·제어 문자를 받지 않고, `py_str` 뒤에
  같은 id 가 둘이면 오류입니다(`1` 과 `"1"` 이 같은 법령으로 충돌하던 문제).
- **위임 사슬**: 뿌리에서 닿지 않는 법령은 지도에 **빈 사슬(`[]`)** 로 남깁니다(열쇠가 없으면 "그런 법령이 없음"과
  구분되지 않음). 이름을 넣지 않는 이유는 소비자(`klaw-rec law_ctx`)가 사슬의 참거짓으로 `rooted` 를 세우기 때문입니다.
  법령 목록에 없는 id 를 가리킨 인용과 버린 간선은 stderr 에 건수로 남깁니다.
- **sem 캐시**: `_meta` 는 리터럴 `true` 여야 하고, 메타의 `rows`(쓴 행 수)가 없거나 정수가 아니거나 실제 행 수와
  다르거나 마지막 줄이 줄바꿈으로 끝나지 않으면 다시 분석합니다. `deleted`·`future`·`expired` 의 `"false"` 문자열은
  참으로 읽지 않습니다. 옵션 서명은 있는 파일을 읽지 못하면 오류입니다(내용 교체가 서명에 빠지지 않음). 임시 파일은 `<id>.jsonl.tmp-<pid>-<n>` 로 고유하고 `create_new` 로 열고
  `fsync` 뒤 이름을 바꿉니다. 캐시 삭제는 데이터 오류일 때만 하고, 일시적 입출력 오류(`OSError`)면 남깁니다.
- **준용**: `subs` 는 `[앞, 뒤]` 두 글자 쌍의 목록이어야 하고, `src_item`·`dst_item`·`dst_mok` 이 정수가 아니면 오류입니다.
  순환은 법령·조·항·호 단위로 판정하고, 피준용 sem 파일이 없으면 옮긴 수 0 으로 성공하지 않고 오류입니다.
  치환쌍이 없거나 대상 밖인 간선, 순환으로 버린 간선은 stderr 에 건수로 남깁니다.
- **penalty**: sem 파일이 없는 법령은 오류입니다(`--sem-dir` 오타). 산출물은 계산이 다 끝난 뒤 임시 파일에서
  이름을 바꿔 쓰므로 중간 오류 시 옛 산출물이 절단되지 않습니다. `ok` 는 리터럴 `true`, `제2조제0항` 같은 0 인용과
  가운데를 채울 수 없는 범위(역방향·100개 초과)는 범위 밖으로 셉니다. `⟦Rk⟧` 가 refs 밖이면 `ref_out_of_range` 로,
  대상 행의 `ir` 이 배열이 아니면 오류로, `ir` 이 없으면 `held_failed` 로 셉니다.
- **합계·coverage**: Counter 쌍은 원소 2개·음수 없음, unit/level 키는 정확히 원소 2개(`[이름, "ok"|"fail"]`)여야 하며
  여분·부족 원소가 있으면 오류이고, `absorb` 의 집계값·`local_reserve` 값은 음수 없는 정수,
  `local_reserve`·`examples` 는 객체이며, 오류 시 부분 반영 없이 통째로 거부합니다.
  (examples 는 확장한 뒤 40건으로 자름)여야 합니다. `by_mod`·`by_rule` 처럼 열쇠를 글로 바꾸는 자리에서 글이 같아지는
  열쇠는 덮어쓰지 않고 합산하고, 단위가 0이면 `coverage` 는 `null` 에 `coverage_defined: false` 입니다.

## 쓰기

```bash
# 워크스페이스 루트(klaw-verify/)에서 빌드 및 시험
cargo build --locked --release -p klaw-sem
cargo test --locked -p klaw-sem

target/release/klaw-sem run --laws LAWS.jsonl --out OUT --version "$VERSION" \
    --refs REFS.jsonl --junyong JUNYONG.jsonl [--knp KNP.jsonl] [--kiwi-model DIR] [--kiwi-lib FILE] \
    [--json orjson|std] [--jobs N] [--window N] \
    [--coverage FILE] [--typing FILE] [--report FILE] [--chains-out FILE] [--penalty FILE] [--penalty-stats FILE]
target/release/klaw-sem chains  --laws LAWS.jsonl --refs REFS.jsonl [--out FILE]
target/release/klaw-sem penalty --laws LAWS.jsonl --sem-dir OUT/sem [--out FILE] [--stats FILE] [--jobs N]
target/release/klaw-sem version --ksem-dir DIR
```

입력

- `--laws`: `b.laws` 전체(문맥 전용 법령 포함, 순서 그대로) 한 줄에 하나. `klaw-xml parse` 의 `{"file","law","err"}` 줄도 받습니다.
  단일 파일 오픈·단일 스트리밍 패스(`scan_laws_single_pass`)로 요약(`LawBrief`), 조례 위임 문구 추출, 문맥 서명 재료를 한 번에 수집하며, 미변경 줄은 `_sem_rec_manifest.bin` 의 `line_sha256` 스캔 캐시로 전체 JSON 역직렬화를 생략합니다 (`#36`).
- `--refs`, `--junyong`: `klaw-resolve` 출력(`refs.jsonl`, `junyong.jsonl`). `--refs` 대신 `--chains`(미리 계산한 사슬 JSON)도 됩니다.
  `--refs` 줄에 `status` 가 있으면(`klaw-check` 검사 뒤 `refs.checked.jsonl`) `ok` 인 인용만 위임 사슬 간선으로 읽고 `fault`·`unverifiable`·`external` 은 건너뜁니다(#846). 알 수 없는 `status` 는 오류입니다.
  `--junyong` 이 없으면 준용 옮기기를 하지 않습니다. 치환쌍이 없어 전파에서 버린 준용 간선 수는 `coverage.json` 의 `junyong_edges`(`rows`·`kept`·`no_subs`·`outside`·`cyclic`)에 남습니다.
- `--version`: 문장층 캐시 버전 문자열(`klaw-build` 가 컴파일 시점 서명으로 계산해 전달). `--ksem-dir` 는 구 디렉터리 기반 해시 하위 호환용 옵션입니다.
- `--knp`: 명사구 층 표(klaw-rec 의 꼴: 줄마다 `{"text","ok","truncated","heads","keys"}`). 주면 `knp.available()` 이 True 인 것과 같고
  (`coverage.np_layer` = true), 없으면 False 인 것과 같습니다. 표에는 run_sem 의 IR 주어와 **준용 치환 뒤의 주어**가 모두 있어야 합니다.
- `--json`: 파이썬은 orjson 이 있으면 sem·샤드·감사 파일을 `orjson.dumps`(빈칸 없음)로, 없으면(`python3 -I`) `json.dumps`(`, `·`: `)로
  씁니다. 같은 바이트를 내려면 파이썬 환경에 맞춰 고릅니다(기본 orjson).

출력: `OUT/sem/<id>.jsonl`, `OUT/shards/*.jsonl`, `OUT/junyong_audit.jsonl`, `--coverage`(`json.dump(indent=1)` 꼴의 `coverage()` 값,
norm_checks 가 덧붙이는 열쇠는 없음), `--typing`(`dump_jsonl` 꼴의 typing 후보), `--penalty`·`--penalty-stats`(`dump_jsonl` 꼴의 행과
`dict(st)`), `--chains-out`, `--report`(`{"laws","cached","errors","typing","junyong_moved","units","parsed","penalty","sem_seconds"}`).

법령 단위 병렬(rayon 스레드, `--jobs`)이고 `--window`(기본 jobs×4) 개씩 읽어 처리한 뒤 법령 순서대로 합칩니다. 스레드마다 한 번에
법령 하나의 sem 줄만 듭니다. 준용 옮기기는 피준용 법령의 sem 줄 가운데 간선이 고를 수 있는 것(`ok` 인 해당 조의 조·항 줄)만 듭니다.
`--rec-ver JSON`(`[VERSION, REC_VERSION, np_avail]`)을 주면 단일 세그먼트 캐시(`OUT/sem/_sem_rec_manifest.bin` + 사전 직렬화 Zstd 세그먼트 Pack `OUT/sem/_rec_blobs.pack`, `#36`)를 구동합니다(`--knp-collect` 실행은 쓰지 않음):
- 개별 `sem/_rec/<법령>.pkl` 수만 개를 열람·생성하지 않고, 256개 샤드 버킷(`{norm,qty,def,dl}-00..63`)·`typing`·`penalty`·통계 슬라이스를 청크 단위(`KLWFRM01` + SHA-256 무결성 검증)로 압축 저장합니다.
- 각 법령이 실제로 질의한 고유 명사구 목록과 결과 다이제스트(`LawKnpSig`)를 기록해 `--knp` 표나 Kiwi `(rm_ns, rg_ns)` 가 바뀌었을 때 해당 명사구 결과가 실제로 바뀐 법령만 부분 재계산하고, 무관한 법령은 즉시 적중합니다.
- 100% 적중 시 개별 `sem/<id>.jsonl` 디스크 재열람 0회로 샤드·`typing`·`penalty`·준용 스냅샷을 스트리밍 복원하며, 변경 법령 비율 10% 미만(`0 < dirty * 10 < total`)에서는 클린 Zstd 청크 프레임을 재압축 없이 스트리밍 CoW 병합해 콜드 빌드 대비 바이트 `0-Diff` 를 보장합니다.
- `--rec-todo` 로 강제 재분석 목록을 받거나 `--rec-todo-out` 으로 미스 법령 목록을 기록하며, 옛 `_rec_cache.pkl` 과 실패 법령의 레거시 `_rec/<id>.pkl` 잔재를 정리합니다.
libkiwi 로 그 자리에서 분석할 때 `--knp-templates` 는 todo 법령에서, 준용 옮기기 전까지 부른 글만 씁니다. `_knp_cache.pkl` 은 다루지 않습니다.

## 환경변수

| 환경변수 | 참조 위치 | 설명 |
|---|---|---|
| `KLAW_SEM_UNIT_CACHE` | `src/sem.rs` | 법령 내 조문/단위 증분 캐시 활성화 여부 (기본 활성; `0` 설정 시 비활성화) |
| `KLAW_SEM_CODE_DELTA` | `src/main.rs` | `--code-delta` 미지정 시 `code_ver` 전이 델타 명세 JSON 경로 |
| `KLAW_REC_PACK_CHUNK_BYTES` | `klaw-rec/src/segpack.rs` | `_rec_blobs.pack` 의 Zstd 청크 분할 목표 비압축 바이트 크기 (`64..=67108864`, 기본 `262144`) |

내장 의존 크레이트(`ksem-front`, `klaw-knp`) 경유로 `KLAW_KB_TERMS`, `KLAW_KIWI_LIB`, `KLAW_KIWI_MODEL`, `KLAW_KNP_CACHE`, `XDG_CACHE_HOME`, `HOME`, `KLAW_GPU_FORCE_CPU`, `KLAW_GPU_BACKEND`, `KLAW_GPU`, `KLAW_GPU_BIN` 도 함께 적용됩니다.

## 현행 검증

구 파이썬 대조 스크립트(`compare.py`)는 순수 Rust 워크스페이스 전환과 함께 퇴역했습니다. 현행 검증은 Rust 단위·통합 시험 및 [`crates/klaw-g1-gate`](../klaw-g1-gate/README.md) 8종 비국소 변이 0-Diff 게이트로 수행합니다.

```bash
cargo test --locked -p klaw-sem
cargo test --locked -p klaw-g1-gate
bash scripts/check.sh
```

## 역사적 포팅 동치 대조 기록 (2026-12-09 스냅샷)

> 아래 표와 수치는 구 파이썬 `stage_sem` 을 Rust `klaw-sem` 으로 이관할 당시(2026-12-09 스냅샷) 퇴역한 대조 하네스로 측정한 역사적 기준 기록입니다.

사례 수는 모드(knp·cached·std)를 합친 것이고 불일치는 모두 0입니다. 사례 하나는 파일 하나(sem 법령 파일, 샤드 파일,
감사·coverage·typing·penalty 파일) 또는 값 하나(파일 목록, 위임 사슬, 캐시 재사용 수, 준용 이동 수, 오류 수)입니다.

| 입력 | 법령(문맥 전용) | 사례 | 불일치 |
|---|---:|---:|---:|
| tests/samples/{sample, equiv, sample_admrul, sample_checks, sample_detc, sample_ext, sample_tax} 폴더마다 | 21 | 411 | 0 |
| law·admrul 이름순 40번째마다 | 750 | 2,883 | 0 |
| ordin 이름순 400번째마다 + law 40번째마다를 문맥으로 | 406 (141) | 1,851 | 0 |
| 위 ordin 에서 법령 5개마다 조 하나를 `future` 로(volatile 81개) | 406 (141) | 1,608 | 0 |
| penalty_targets 합성 입력(law·admrul sem 줄의 양상·ok·refs 를 바꾸고 `⟦Rk⟧를 위반` 을 심음), seed 1·2·3 | 750 | 6 (후보 행 442·434·471) | 0 |

law·admrul 표본: 단위 66,244 (IR 64,188), 샤드 파일 200, 준용으로 옮긴 규범 585(명사구 층 켬)·368(끔),
감사 줄 699, 법률유보 후보 1,831, 위임 사슬 78, knp 표 15,811 글. 실데이터 표본에는 penalty 후보 행이 없어(인용 22개 모두
의무가 있거나 범위 밖) 합성 입력으로 행을 만들었습니다.

## 잰 값

`/usr/bin/time` 의 경과 시간과 최대 RSS. 파이썬은 진짜 `klawc.stage_sem`(fork Pool, jobs=2; 자식 프로세스 RSS 는 time 의
최대값에 따로 잡히지 않으므로 실제 합은 더 큼)이고 명사구 층(Kiwi)을 스스로 돌립니다. Rust 는 명사구 층을 표로 받습니다.
둘 다 `penalty_targets` 포함. 공용 서버에 다른 일이 있을 때라 시간은 대략입니다.

| 입력 | 실행 | 시간 | 최대 RSS |
|---|---|---:|---:|
| law·admrul 750 | 파이썬 python3 (knp, orjson), 새로 | 50.7 s | 1,049 MB |
| | Rust jobs=1, 새로 | 71.3 s | 101 MB |
| | Rust jobs=2, 새로 | 42.9 s | 137 MB |
| | 파이썬, sem 캐시 | 8.2 s | 760 MB |
| | Rust jobs=2, sem 캐시 | 3.4 s | 106 MB |
| | 파이썬 python3 -I (knp 끔, json), 새로 | 41.2 s | 547 MB |
| | Rust jobs=2 std, 새로 | 43.5 s | 111 MB |
| ordin 406 (+문맥 141) | 파이썬 knp, 새로 | 14.9 s | 919 MB |
| | Rust jobs=1 / jobs=2, 새로 | 19.5 s / 11.7 s | 56 / 83 MB |
| | 파이썬 / Rust jobs=2, sem 캐시 | 3.6 s / 1.1 s | 593 / 34 MB |
| | 파이썬 -I / Rust std jobs=2, 새로 | 10.5 s / 10.8 s | 468 / 78 MB |

새로 분석하는 시간은 거의 모두 문장 분석(ksem-front)이라 jobs=2 에서 파이썬(C 확장 + fork 2개)과 비슷합니다. 메모리는 5~10분의 1이고,
캐시를 쓰는 길은 2~3배 빠릅니다.

## 맞춘 파이썬 의미 (함정)

- **JSON 바이트 꼴이 환경에 달림**: orjson 이 있으면 sem·샤드·감사 파일이 빈칸 없는 꼴, 없으면 `json.dumps` 꼴. `dump_jsonl` 과
  `penalty_targets` 안의 `json.dumps(c)` 는 늘 `json.dumps` 꼴. `--json` 으로 고릅니다. 이스케이프(제어 문자만, `\u00xx` 소문자)는 같습니다.
- **`round(x, 4)`**: 10진 4자리로 정확히 반올림(같은 거리는 짝수: `round(1/32, 4) == 0.0312`)하고 가장 짧은 repr 로 씀(`1.0`).
- **Counter 순서**: `Counter.update` 는 새 열쇠를 끝에 붙이고, `most_common` 은 수 내림차순의 안정 정렬(같은 수는 처음 센 순서).
  `dict(most_common())`, `most_common(60)` 의 `[열쇠, 수]` 목록, `examples` 의 "40개 미만이면 통째로 더함"(40을 넘을 수 있음).
- **coverage 의 열쇠**: `by_level` 은 `str(lv)`, `None`·bool 열쇠는 json.dumps 처럼 `"null"`·`"true"`. 단위 dict 는 `ok, fail, rate` 순.
- **`put` 의 `res.update`**: 이미 있는 열쇠는 자리를 지키고 값만 바뀜(`r["ok"] = ok; r["text"] = t` 도 같음).
- **캐시**: 첫 줄이 JSON 이 아니거나 뒤 줄 하나라도 깨지면(ValueError) 다시 분석하고 덮어씀. `_meta`·sha256·version 이 다르면 다시 분석.
  volatile 법령은 파일이 있어도 읽지 않고 쓰지 않음(그래서 그 법령의 예전 sem 파일이 있으면 준용·penalty 는 그 파일을 읽음 — 파이썬과 같음).
- **준용 치환 정규식**: 길이 내림차순(같으면 처음 나온 순서, 같은 a 는 마지막 b) 대안의 왼쪽 우선 일치. a 가 한글로 끝나면
  `(?![서원관소청실표권금비율])` 를 붙이는데, 판정 `re.search(r"[가-힣]$", a)` 의 `$` 는 끝 줄바꿈 앞에서도 맞으므로 "가\n" 도 붙음.
  감사 줄의 `before` 는 바꾸기 전 글 전체, 간선 정보는 그 뒤에 붙음. 바꾸는 열쇠는 IR 에 있을 때만, 목록은 원소마다, dict 등은 그대로.
- **준용 순환**: 조 단위 그래프의 강연결 요소(크기 2 이상이거나 제 고리)가 같은 간선만 건너뜀. 간선은 6-튜플 열쇠로 정렬(글은 코드포인트 순 =
  UTF-8 바이트 순), 같은 열쇠는 마지막 준용.
- **위임 사슬**: 파이썬 그래프는 str 의 set 이라 결과 dict 의 순서가 PYTHONHASHSEED 에 따라 바뀝니다. 직접 지배자는 유일하므로 값은
  같고, 이 판은 이웃을 정렬해 돕니다. `names.get(x, x)`, `lv.get(b, 9) < lv.get(a, 0)`, 같은 id 는 마지막 법령.
- **penalty_targets**: `"".join(ref.split())`(파이썬 공백), `\d` 는 유니코드 10진 숫자(값까지), 64비트를 넘는 번호는 대상 없음으로 셈,
  `sorted(set)` 양상, 인용문 `[:160]` 은 글자 단위, 집계 열쇠는 처음 센 순서.
- **오류 순서**: 파이썬 Pool 경로의 `law_errors` 는 끝난 순서(비결정적)라 이 판은 법령 순서로 씁니다.

## 파이프라인 연동 현황 (v2 순수 Rust)

- 명사구 층(`klaw-knp`, `libkiwi` v0.25.0 C API `dlopen`)이 순수 Rust 로 통합되어 `--kiwi-model` 지정 시 별도 파이썬 프로세스나 외부 표 생성 없이 `klaw-sem` 내부에서 직접 형태소·명사구 분석과 `knp.sqlite` 캐싱을 수행합니다.
- `klaw-lean4` 의 `klaw-build` 가 `klaw-sem` 과 `klaw-norm` 을 직접 구동합니다.
- 64비트를 넘는 정수가 IR 에 나오면 `orjson`·`std` 모드 모두 명시 오류로 거부합니다.
