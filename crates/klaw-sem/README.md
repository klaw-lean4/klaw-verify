# klaw-sem

문장층 단계(`klawc.stage_sem`)의 이음을 Rust 로 옮긴 것입니다 (#180). 문장 분석은 `rust/ksem-front`(ksem.py 포팅),
레코드 추출과 통계는 `rust/klaw-rec` 를 경로 의존으로 그대로 쓰고(고치지 않음), 이 크레이트는 그 둘을 법령 단위로
묶어 파이썬과 같은 파일을 씁니다. 결정적 코드만 쓰고 파이프라인에 LLM 은 없습니다.

## 옮긴 것

| 파이썬 | Rust |
|---|---|
| `ksemcheck.sem_law(law)`: 조·항·호·목을 ksem 에 보내는 순서·조건, `put(...)` 의 열쇠 순서, 호·목의 `ok`·`text` | `src/sem.rs` `sem_law` |
| `ksemcheck._worker`: `sem/<id>.jsonl` 캐시(첫 줄 `_meta`, sha256 + VERSION 비교, `.tmp` 뒤 이름 바꾸기), 기준일에 따라 바뀌는(volatile, `future` 조가 있는) 법령은 캐시를 읽지도 쓰지도 않음 | `src/sem.rs` `worker` |
| `ksemcheck.run_sem.absorb`: 통계 합치기(`total`), 샤드 줄(norm → qty → def → dl, 처음 쓸 때 만듦, 시작할 때 `shards/*.jsonl` 지움), `typing_all`, `errors`, 캐시 재사용 수 | `src/main.rs` `cmd_run`, `src/total.rs` |
| `ksemcheck.coverage(total, errors)` | `src/total.rs` `coverage` |
| `ksemcheck.delegation_chains(laws, refs)` + `analysis.dominators`·`dominated_by` | `src/chains.rs` |
| `ksemcheck.propagate_junyong(laws, junyong, out, chains)` + `analysis.sccs` | `src/junyong.rs` |
| `klawc.penalty_targets(sem_dir, laws)` (develop 의 klawc.py, #141) | `src/penalty.rs` |
| `ksemcheck.VERSION` 계산 | `src/lib.rs` `version_from_dir` |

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
- **합계·coverage**: Counter 쌍은 원소 2개·음수 없음, `absorb` 의 집계값·`local_reserve` 값은 음수 없는 정수,
  `local_reserve`·`examples` 는 객체이며, 오류 시 부분 반영 없이 통째로 거부합니다.
  (examples 는 확장한 뒤 40건으로 자름)여야 합니다. `by_mod`·`by_rule` 처럼 열쇠를 글로 바꾸는 자리에서 글이 같아지는
  열쇠는 덮어쓰지 않고 합산하고, 단위가 0이면 `coverage` 는 `null` 에 `coverage_defined: false` 입니다.

## 쓰기

```bash
source ~/.cargo/env
cd rust/klaw-sem && cargo build --release -j 2     # 공용 서버에서는 systemd-run --user --scope -p MemoryMax=3G … 아래에서
target/release/klaw-sem run --laws LAWS.jsonl --out OUT --version "$VERSION" \
    --refs REFS.jsonl --junyong JUNYONG.jsonl [--knp KNP.jsonl] [--json orjson|std] [--jobs N] [--window N] \
    [--coverage FILE] [--typing FILE] [--report FILE] [--chains-out FILE] [--penalty FILE] [--penalty-stats FILE]
target/release/klaw-sem chains  --laws LAWS.jsonl --refs REFS.jsonl [--out FILE]
target/release/klaw-sem penalty --laws LAWS.jsonl --sem-dir OUT/sem [--out FILE] [--stats FILE] [--jobs N]
target/release/klaw-sem version --ksem-dir ksem
```

입력

- `--laws`: `b.laws` 전체(문맥 전용 법령 포함, 순서 그대로) 한 줄에 하나. `klaw-xml parse` 의 `{"file","law","err"}` 줄도 받습니다.
  세 번 훑습니다: 요약(id·name·kind·context), run_sem(문맥 전용이 아닌 법령을 창 단위로), 준용 간선의 src 법령만 다시 읽기.
- `--refs`, `--junyong`: `klaw-resolve` 출력(`refs.jsonl`, `junyong.jsonl`). `--refs` 대신 `--chains`(미리 계산한 사슬 JSON)도 됩니다.
  `--refs` 줄에 `status` 가 있으면(`klaw-check` 검사 뒤 `refs.checked.jsonl`) `ok` 인 인용만 위임 사슬 간선으로 읽고 `fault`·`unverifiable`·`external` 은 건너뜁니다(#846). 알 수 없는 `status` 는 오류입니다.
  `--junyong` 이 없으면 준용 옮기기를 하지 않습니다. 치환쌍이 없어 전파에서 버린 준용 간선 수는 `coverage.json` 의 `junyong_edges`(`rows`·`kept`·`no_subs`·`outside`·`cyclic`)에 남습니다.
- `--version`: `ksemcheck.VERSION`(파이썬 쪽이 넘김). 또는 `--ksem-dir ksem` 으로 같은 식(sha256(ksem.py + _ksem_fast.c + `sem-format-2`) 앞 16자리)을 계산.
- `--knp`: 명사구 층 표(klaw-rec 의 꼴: 줄마다 `{"text","ok","truncated","heads","keys"}`). 주면 `knp.available()` 이 True 인 것과 같고
  (`coverage.np_layer` = true), 없으면 False 인 것과 같습니다. 표에는 run_sem 의 IR 주어와 **준용 치환 뒤의 주어**가 모두 있어야 합니다.
- `--json`: 파이썬은 orjson 이 있으면 sem·샤드·감사 파일을 `orjson.dumps`(빈칸 없음)로, 없으면(`python3 -I`) `json.dumps`(`, `·`: `)로
  씁니다. 같은 바이트를 내려면 파이썬 환경에 맞춰 고릅니다(기본 orjson).

출력: `OUT/sem/<id>.jsonl`, `OUT/shards/*.jsonl`, `OUT/junyong_audit.jsonl`, `--coverage`(`json.dump(indent=1)` 꼴의 `coverage()` 값,
norm_checks 가 덧붙이는 열쇠는 없음), `--typing`(`dump_jsonl` 꼴의 typing 후보), `--penalty`·`--penalty-stats`(`dump_jsonl` 꼴의 행과
`dict(st)`), `--chains-out`, `--report`(`{"laws","cached","errors","typing","junyong_moved","units","parsed","penalty","sem_seconds"}`).

법령 단위 병렬(rayon 스레드, `--jobs`)이고 `--window`(기본 jobs×4) 개씩 읽어 처리한 뒤 법령 순서대로 합칩니다. 스레드마다 한 번에
법령 하나의 sem 줄만 듭니다. 준용 옮기기는 피준용 법령의 sem 줄 가운데 간선이 고를 수 있는 것(`ok` 인 해당 조의 조·항 줄)만 듭니다.
`--rec-ver JSON`(`[VERSION, REC_VERSION, np_avail]`)을 주면 파이썬 `run_sem`(#186)의 법령별 레코드 캐시를 맡습니다: 실행 머리에서
`sem/_rec_index.pkl` 과 파일 유무로 다시 분석할 법령(todo, volatile 은 늘)을 정하고(`--rec-todo` 로 받거나 `--rec-todo-out` 으로 남김),
그 법령의 `sem/_rec/<법령>.pkl` 을 작업 스레드가 한 법령씩 쓰며, 색인을 고치고 옛 `_rec_cache.pkl` 을 지웁니다(`--knp-collect` 실행은 쓰지 않음).
libkiwi 로 그 자리에서 분석할 때 `--knp-templates` 는 todo 법령에서, 준용 옮기기 전까지 부른 글만 씁니다. `_knp_cache.pkl` 은 다루지 않습니다.

### 파이썬 쪽이 이 크레이트를 쓰려면 (stage_sem)

1. `b.laws` 를 `laws.jsonl`, `b.refs`·`b.junyong` 을 JSONL 로 씁니다(또는 klaw-xml·klaw-resolve 출력을 그대로).
2. 명사구 층이 켜져 있으면 knp 표를 만듭니다(지금은 파이썬 `knp.analyze` 로만 가능, 아래 "Kiwi").
3. `klaw-sem run --laws … --refs … --junyong … --out b.out --version S.VERSION --json (orjson 있으면 orjson, 아니면 std)
   --coverage C --typing T --report R [--knp K] [--penalty P --penalty-stats PS]` 를 부릅니다.
4. `b.rep = json.load(C)`, `b.typing = [json.loads(l) for l in T]`, 출력용 수(`cached`, `junyong_moved`)는 R 에서.
   norm_checks 는 `penalty_targets(...)` 대신 P·PS 를 읽으면 됩니다(sem 단계 뒤 sem 폴더가 바뀌지 않으므로 같은 값).

## 파이썬과 견주기

```bash
python3 rust/klaw-sem/compare.py --work W [--every N] [--ctx DIR --ctx-every M] [--jobs 2] [--rust-jobs 2,1] [--modes knp,cached,std] 경로...
```

1. W 에 입력이 없으면 파이썬 prepare·parse·resolve 로 `laws.jsonl`(b.laws)·`refs.jsonl`·`junyong.jsonl` 을 만듭니다.
2. `knp`: `python3`(orjson·kiwipiepy 있음)로 진짜 `klawc.stage_sem` 을 빈 폴더에서 돌리고(jobs, fork Pool), 같은 sem 캐시로
   run_sem(jobs=1)·propagate_junyong 을 다시 돌려 `knp.analyze` 호출을 기록한 `knp.jsonl` 을 만든 뒤, Rust 를 빈 폴더에서 돌립니다.
   `cached`: 두 폴더에서 한 번 더(캐시 읽는 길). `std`: `python3 -I`(orjson·kiwipiepy 없음)와 `--json std`, knp 없음.
3. sem 파일(목록과 바이트), 샤드(목록과 바이트), `junyong_audit.jsonl`, coverage.json, typing, penalty 행·집계, 위임 사슬(열쇠로),
   캐시 재사용 수·준용 이동 수·오류 수를 견줍니다. 다르면 첫 차이의 JSON 경로를 보이고 종료 코드 1.
4. `--penalty-synth K` 는 이미 돌린 작업폴더의 sem 줄을 seed 1..K 로 바꿔(양상·ok·refs, 벌칙 줄에 `⟦Rk⟧를 위반`) 파이썬
   `penalty_targets` 와 `klaw-sem penalty` 의 행·집계를 견줍니다.

## 견준 결과 (2026-12-09 스냅샷)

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

## 남은 것

- **법령 오류 메시지**: 파이썬은 `f"{type(e).__name__}: {e}"` 입니다. 이 판의 오류 글은 klaw-rec·이 크레이트가 만든 것이라 다를 수
  있습니다(표본에서는 오류가 없었음). 64비트를 넘는 정수가 IR 에 나오면 orjson 꼴은 파이썬처럼 그 법령이 오류이지만, `json.dumps` 꼴
  (파이썬은 그대로 씀)은 이 판에서도 오류가 됩니다.
- 명사구 캐시(`_knp_cache.pkl`, 파이썬 피클)는 다루지 않습니다(템플릿 줄만 냄).
- 명사구 층(knp.py) 자체는 옮기지 않았습니다(아래).
- `stage_sem`·`stage_norm_checks` 가 이 이진을 부르도록 잇는 일(다른 에이전트 몫).

## Kiwi 를 Rust 에서 부를 수 있나 (조사만)

- 서버의 kiwipiepy 0.25.1 휠(`pip show -f kiwipiepy`)에는 `_kiwipiepy.abi3.so`(42 MB) 하나뿐이고, Kiwi C++ 라이브러리가 그 안에
  정적으로 들어 있습니다. 동적 심볼 표에 내보낸 것은 `PyInit__kiwipiepy`, mimalloc·cpuinfo·streamvbyte, C++ 이름의 `kiwi::gemm`·`qgemm`
  내부 함수뿐이고 C API(`kiwi_init`, `kiwi_analyze` 같은 `kiwi_*`)는 없습니다. 헤더(`kiwi/capi.h`)도, 따로 된 `libkiwi.so` 도 서버에
  없습니다(파일 시스템 전체를 찾음). 따라서 설치된 휠을 Rust 에서 직접 부를 길은 없습니다(파이썬 확장을 PyO3 로 불러 쓰면 파이썬을
  띄우는 것과 같음).
- 모델 파일은 `kiwipiepy_model` 0.25.0(105 MB, `cong.mdl`·`*.dict` 등)으로 따로 있어 재사용할 수 있습니다.
- 길: Kiwi 원본 저장소(bab2min/Kiwi)의 0.25.1 태그를 CMake 로 빌드하면 C API(`include/kiwi/capi.h`, `libkiwi.so`)가 나옵니다.
  Rust 에서는 bindgen 이나 손으로 쓴 `extern "C"` 로 그것을 부르고, 모델 경로를 `kiwipiepy_model` 폴더로 주면 됩니다. C++17·CMake
  빌드 도구가 필요하고, 결과가 파이썬과 같으려면 같은 판(0.25.1)·같은 모델·같은 옵션(`num_workers=0`, 기본 `match_options`, typo 끔 등
  `knp.kiwi()` 와 같은 설정)이어야 합니다. 그 위에 knp.py 의 명사구 문법·읽기 열거(`analyze`, `np_key`)를 옮겨야 knp 표가 필요 없어집니다.
  빌드와 대조는 하지 않았습니다(조사만).
