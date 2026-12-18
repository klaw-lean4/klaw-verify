# klaw-rec

`ksem/ksemcheck.py` 의 5단계 작업자(`_worker`)가 문장 분석 **뒤에** 하는 일, 곧 검사 레코드 추출과 통계,
그리고 `run_sem.absorb` 의 샤드 쓰기를 Rust 로 옮긴 것입니다 (#180). 같은 입력에서 파이썬과 키, 키 순서,
값, 형이 같은 레코드를 내고, 샤드 파일은 바이트까지 같습니다.

결정적 코드만 씁니다. 파이프라인에 LLM 은 없습니다.

## 옮긴 것 (ksem/ksemcheck.py)

- `law_records` 와 그 도우미: `resolve_anaphora`, `fold_items`, `deadlines`, `exc_atom`, `norm_np`, `canon`,
  `sort_conj`, `cond_atom`, `cond_lits`, `lemma`, `unref`, `deleg_atoms`, `quantities_ex`(+ `mask_nonbounds`,
  모듈 계수기 `QTY_DROPPED` 의 법령별 증가분), `analysis.UnionFind` 의 쓰임
- `_stats`, `def_flow`, `ksem_label`, `new_stats` 의 모양
- `law_ctx`, `family_key`, `level_of`, `_SKIP_TITLE_RX`
- `shard_of`, `_dumps_bytes_line`(orjson 출력), `run_sem.absorb` 의 샤드 줄 쓰기(법령 순서, norm → qty → def → dl)

옮기지 않은 것: `sem_law`(문장 파서, ksem.py 포팅은 따로), `knp.analyze`(명사구 층, Kiwi 형태소 분석),
`run_sem` 의 캐시 판정(`_rec_index.pkl`, `_knp_cache.pkl`. 레코드 파일 `sem/_rec/<lid>.pkl` 쓰기는 `--rec-dir`·`src/recpkl.rs`), 통계 합치기(`total`)와
`coverage`, `propagate_junyong`, `delegation_chains`, 7단계 검사.

## 빌드

```bash
source ~/.cargo/env
cd rust/klaw-rec
cargo build --release -j 2      # 공용 서버에서는 메모리 상한(systemd-run ... MemoryMax) 아래에서
cargo test --release -j 2
```

## 쓰기

```bash
target/release/klaw-rec records --laws LAWS.jsonl --sem-dir OUT/sem --sem-version V [--chains CHAINS.json] [--knp KNP.jsonl] \
    [--shards DIR] [--out FILE|-] [--jobs N] [--window N]
```

인자는 닫힌 목록입니다. 모르는 옵션(`--job 4` 같은 오타), `--` 없는 토큰(`laws FILE`), 같은 옵션의 반복,
값을 삼킨 옵션(`--laws --sem-dir DIR`)은 모두 종료 코드 2로 끝납니다. `--jobs`·`--window` 가 음이 아닌 정수가 아니거나,
`--window` 가 0 이면 같은 자리에서 멈춥니다. `--rec-dir`에는 `--rec-ver`, `--rec-ids`에는 `--rec-dir`,
`--kiwi-lib`·`--knp-keep` 에는 `--kiwi-model`, `--knp-templates` 에는 `--knp` 나 `--kiwi-model` 이 필요합니다.

입력

- `--laws`: 한 줄에 법령 dict 하나(`parse_law_xml` 결과, `klaw-xml parse` 의 `{"file","law","err"}` 줄도 받음).
  `run_sem(laws, …)` 에 넘기는 목록 그대로입니다(부르는 쪽이 `context` 법령을 뺍니다). 쓰는 키는
  `id`, `name`, `kind`, `org`, `sha256`, `articles[].code`, `articles[].title`.
  - `err` 가 실린 줄은 처리하지 않고 건너뛰며, `law` 가 `null` 인 줄도 건너뜁니다. 건너뛴 수는 마지막 줄의
    `skipped=N (err=A, null=B)` 로 보고합니다(예전에는 조용히 사라졌습니다).
  - 같은 `id` 가 두 번 나오면 두 번째부터는 그 줄을 `err` 로 내고 처리하지 않습니다(샤드 중복과 레코드 캐시 병렬 쓰기 방지).
  - `id` 는 파일 이름으로 쓸 수 있어야 합니다(`[A-Za-z0-9_.-]`, 120자 이하, `.` 으로 시작하지 않음). 아니면 그 법령은 오류입니다.
- `--sem-dir`: `OUT/sem/<id>.jsonl`(첫 줄 `_meta`, 그다음 IR 한 줄씩). 다음이 모두 맞아야 그 법령을 처리합니다.
  - `_meta` 가 `true` (참값 `1`·`"x"` 는 받지 않음)
  - 법령의 `sha256` 이 있고 `_meta.sha256` 과 같음 — 해시가 없는 법령은 다른 법령의 캐시를 받아들이지 않고 오류입니다.
  - `_meta.version` 이 `--sem-version` 과 같음(`--sem-version` 은 필수)
- `--chains`: `delegation_chains(laws, refs)` 의 dict (`{id: [이름, …]}`) JSON. 없으면 모든 사슬이 None.
- `--knp`: 명사구 층 표. 줄마다 `{"text": 주어 원문, "ok", "truncated", "heads": [[…]], "keys": [...]}`,
  `keys = sorted({knp.np_key(x) for x in analyze(text)["readings"]})`. 주면 `_knp.available()` 이 True 인 것과 같고,
  표에 없는 주어가 나오면 그 법령은 오류입니다. 주지 않으면 `available()` 이 False 인 것과 같습니다.
  - 칸의 형을 가립니다: `ok`·`truncated` 는 참거짓으로 꼭 있어야 하고, `heads` 는 목록의 목록, `keys` 는 문자열 목록입니다.
    같은 `text` 가 두 번 나오면 오류입니다. 오류 메시지는 `파일:줄` 을 답니다.

- `--knp-collect FILE` (통합용): 표를 보지 않고, `law_records` 가 `knp.analyze` 를 부를 자리의 주어 글을 모아 정렬해
  한 줄에 JSON 문자열 하나로 씁니다. 그 자리 뒤의 흐름(어느 IR 을 보는가)은 명사구 결과와 무관하므로, 모은 글이 파이썬이
  부르는 글과 같습니다. 이때 `--out` 의 레코드는 명사구 층이 없는 것처럼 나오므로 쓰지 않습니다(`klawc` 의 `sem_rec` 단계가
  이 글만 kiwipiepy 로 분석해 `--knp` 표를 만듭니다).

출력

- `--out`: 법령마다 한 줄, 입력 순서대로 `{"id", "st", "recs": [norms, qtys, defs, typing, dls], "err"}`.
  `st` 는 `_stats` 결과에 `qty_drop` 을 넣고 `examples` 를 dict 로 바꾼 것(`_worker` 가 돌려주는 것)이며,
  Counter 는 `[[열쇠, 수], …]`(처음 센 순서, 튜플 열쇠는 배열)입니다. 열쇠의 같음은 파이썬 dict 를 따릅니다
  (`1`·`1.0`·`true` 는 같은 열쇠). `st.expired` 는 만료 표지가 붙은 레코드 수입니다(`norm`·`qty`·`def`·`deadline`·`typing`).
  파이썬 Counter 로 되돌리려면
  `Counter({tuple(k) if isinstance(k, list) else k: n for k, n in pairs})`. 레코드 안의 튜플(`conds` 의
  `(원자, 부정)`)은 JSON 배열입니다(orjson 샤드와 같음).
- `--shards`: `run_sem` 처럼 폴더의 `*.jsonl`(확장자 대소문자 무시)을 지우고 `{norm,qty,def,dl}-NN.jsonl` 을 씁니다.
  오류 난 법령은 쓰지 않습니다(파이썬 `errors[lid]`). 이름이 `*.jsonl` 인 폴더가 있으면 일부를 지운 뒤 멈추지 않고,
  지우기 전에 확인해 종료 코드 2로 끝납니다.
- 법령 단위 병렬(rayon, `--jobs`), `--window`(기본 jobs×4) 개씩 읽고 바로 내보내므로 말뭉치 전체를 들지 않습니다.
  sem 파일이 큰 법령(수십 MB)이 있어 창을 작게 둡니다. 창 크기만큼 미리 할당하지는 않습니다.
- 산출물을 지우는 순서: 입력(`--laws`·`--chains`·`--knp`·`--rec-ids`)을 모두 연 뒤에 `--shards` 를 정리하고
  `--out` 을 자릅니다. 입력 경로 오타로 기존 산출물이 먼저 사라지지 않습니다. 다만 `--knp-templates`·`--knp-collect` 는
  본 출력을 다 쓴 뒤에 쓰므로, 그 쓰기가 실패하면 본 출력과 함께 종료 코드 2가 나갑니다.

종료 코드

- `0`: 적어도 한 법령을 처리했습니다(법령별 오류가 일부 있어도 0 — `errors=` 로 보고).
- `1`: 처리한 법령 수와 오류 수가 같거나(전건 실패), 입력이 모두 건너뛴 줄뿐이라 산출물이 비었습니다.
- `2`: 인자·입력·출력 파일 오류(패닉 대신 메시지).


## 파이썬과 견주기

```bash
python3 rust/klaw-rec/compare.py --work 작업폴더 [--every N] [--jobs 2] 경로...   # 처음에 파이썬 빌드
python3 rust/klaw-rec/compare.py --work 작업폴더                                   # 빌드가 있으면 바로 견줌
python3 rust/klaw-rec/compare.py --work 작업폴더 --no-knp                          # 명사구 층 없이
python3 rust/klaw-rec/compare.py --work 새폴더 --mutate 작업폴더 --seed 1           # 합성 입력
```

1. 작업폴더에 빌드가 없으면 `klawc.Build` + `run_build(prepare, parse, resolve, sem)` 으로 sem 캐시를 만들고
   `laws.jsonl`, `chains.json` 을 씁니다.
2. 법령마다 `law_ctx → law_records → _stats` 를 파이썬으로 돌려 기대값을 만들며 `knp.analyze` 호출을 기록해
   `knp.jsonl` 을 씁니다.
3. 진짜 `run_sem` 을 다시 돌려(sem 캐시 사용) 샤드를 `py_shards/` 에 둡니다.
4. klaw-rec 의 법령별 줄은 디코드한 값(첫 차이의 JSON 경로)과 `json.dumps(…, ensure_ascii=False)` 바이트로,
   샤드 파일은 바이트로 견줍니다. `cases=N mismatches=M`, 불일치가 있으면 종료 코드 1.

`--mutate` 는 실데이터 sem 줄의 글에 파이썬 의미의 함정(아랍-인도 숫자, 끝 줄바꿈, U+001C·전각·NBSP 공백,
앞뒤 공백)을 결정적으로 심어 같은 비교를 합니다.

## 견준 결과 (2026-12-09 스냅샷)

| 입력 | 법령 | 사례(법령+샤드 파일) | 불일치 |
|---|---:|---:|---:|
| tests/samples/{sample, sample_ext, sample_checks, equiv, sample_admrul, sample_tax} | 20 | 59 | 0 |
| law·admrul 이름순 40번째마다 | 750 | 950 | 0 |
| ordin 이름순 200번째마다 | 812 | 1017 | 0 |
| 위 law·admrul 의 합성 입력, seed 1·2·3 | 750×3 | 950×3 | 0 |
| law·admrul, ordin 을 명사구 층 없이 | 750, 812 | 950, 1017 | 0 |

law·admrul 표본: 규범 35467줄, 수치 2803, 정의 1395, 기한 13, 타입 후보 1831, 버린 수치 구간 143, 샤드 파일 200개.

시간과 최대 RSS (`/usr/bin/time`, sem 캐시가 있고 레코드 캐시가 없을 때). 파이썬은 `run_sem` 전체이고
명사구 층(Kiwi, 디스크 캐시 적재 포함)을 스스로 돌립니다. Rust 는 명사구 층을 표로 받습니다.

| 입력 | 파이썬 jobs=1 | 파이썬 jobs=2 | Rust jobs=1 | Rust jobs=2 |
|---|---|---|---|---|
| law·admrul 750 | 14.2 s, 333 MB | 8.2 s, 582 MB | 3.2 s, 72 MB | 2.4 s, 97 MB |
| ordin 812 | 4.3 s, 196 MB | 4.0 s, 463 MB | 2.1 s, 31 MB | 1.4 s, 41 MB |

Rust 시간의 약 40% 는 sem JSONL 을 `serde_json::Value` 로 읽는 데 듭니다.

## 맞춘 파이썬 의미 (함정)

- **칸의 형**: sem 캐시의 `_meta`·`sha256`·`version`, knp 표의 `ok`·`truncated`·`heads`·`keys`, sem 줄의 `ir`·`readings` 는
  형을 가립니다(참거짓은 참거짓, 목록은 목록). 형이 어긋나면 그 법령(또는 표 전체)이 오류로 끝납니다.
  `readings` 는 정수값 실수(`2.0`)를 받고 1 미만은 오류입니다. 효력 기한은 칸의 존재가 아니라 값(참거짓)으로 판단합니다.
- **`\s`, `str.split()`, `strip()`**: `str.isspace()` 기준(U+001C~U+001F 포함). klaw-xml 의 파이썬 표로 판정하고,
  정규식의 `\s` 는 그 글자 집합의 클래스로 바꿉니다. `\d` 는 `isdecimal`(Nd) 집합입니다.
- **`int()`·`Fraction()`**: 아랍-인도 숫자 같은 유니코드 숫자도 값으로 읽습니다. 수치 구간은 `BigRational`
  (늘 기약분수, 크기 제한 없음)이고 `[분자, 분모]` 로 냅니다. i64 를 넘으면 그 법령은 오류입니다
  (orjson 이 64비트를 넘는 정수에서 예외를 내는 것과 같은 자리).
- **`$`**: MULTILINE 없는 `$` 는 끝 또는 끝 줄바꿈 바로 앞에서 맞습니다. 줄바꿈으로 끝나는 글에는 `(?=\n?\z)` 판을 씁니다.
- **되짚기 순서**: `ANAPH_RX` 의 `\s+(?!법|…)` 는 되짚어 짧게 맞을 수 있습니다(`"그  법"` 은 빈칸 하나에서 맞음).
  앞보기·뒤보기가 있는 식(`ANAPH_RX`, `_FAULT_RX`, `DELEG_RX`)은 fancy-regex 로 돌립니다. 나머지는 regex 크레이트의
  leftmost-first(지연 수량자 `{2,8}?`, 대안 순서 포함)로 파이썬과 같은 일치와 잡힘 묶음을 냅니다.
- **`PERIOD_BEFORE.search(text, 0, m.start())`**: endpos 를 끝으로 보는 `매\s*$` 이므로 앞 글의 뒤 공백을 지우고 `매` 로 끝나는지 봅니다.
- **`def_flow` 의 정의어 정규식**: 길이 내림차순 대안의 findall 은 가장 왼쪽·가장 긴 일치와 같아 Aho-Corasick
  LeftmostLongest 로 셉니다. 정의어가 빈 글(`"   "`)이면 빈 대안이 어느 자리에서든 맞으므로 늘 나옵니다.
  집합 순서는 결과에 닿지 않습니다(수만 셉니다).
- **dict 키 순서**: `{**base, "subj": …}` 는 `subj` 자리를 그대로 두고 값만 바꿉니다(`preserve_order` Map 의 insert).
  `quantities_ex` 의 결과는 단위 종류가 처음 나온 순서입니다.
- **정렬**: `sorted` 의 글 비교는 코드포인트 순 = UTF-8 바이트 순. `(원자, 부정)` 쌍은 사전식, False < True.
  `sorted(set(…))`, `dict.fromkeys` 순서를 그대로 따릅니다. 열쇠 목록은 정렬된 뒤에 `unref` 합니다(`variants` 순서).
- **참거짓**: `x.get(k)` 의 참거짓(None, "", 0, [], {})과 `bool(a) or b` 가 b 를 그대로 내는 것(`truncated`).
- **글자 단위 자르기**: `text[:300]`, `[:240]`, `[:200]`.
- **`act.index("@")`**: 첫 `@` 부터(목적어나 인용문에 `@` 가 있어도).
- **`str.strip("「」")`**, `unref` 의 `⟦Rn⟧` 번호가 범위 밖이면 그대로 둡니다.
- **JSON**: orjson 과 serde_json 의 압축 출력은 같습니다(제어 문자만 `\uXXXX`·`\n` 등, `/`·U+2028 은 그대로).

## 파이썬 쪽이 이 크레이트를 쓰려면

`run_sem` 에서 `_worker` 의 `law_records`/`_stats` 부분과 `absorb` 의 샤드 쓰기를 바꿉니다.

1. sem 캐시를 채웁니다(지금처럼 `_worker` 의 `sem_law` 부분, 또는 ksem.py 포팅). volatile 법령은 따로 파일을 둡니다.
2. `laws.jsonl`(run_sem 에 넘기는 법령, 순서 그대로), `chains.json`, 그리고 명사구 층이 켜져 있으면
   `knp.jsonl`(그 법령들의 IR 주어 `ir["subj"]` 마다 `analyze` 결과의 ok·truncated·heads·keys)을 씁니다.
3. `klaw-rec records … --shards OUT/shards --out recs.jsonl` 을 부르고, `recs.jsonl` 에서 `st`(Counter 로 되돌림),
   `typing`, `err` 를 읽어 `total`·`errors`·`typing_all` 을 채웁니다. 레코드 캐시를 쓰려면 이 줄을 그대로 저장합니다.
