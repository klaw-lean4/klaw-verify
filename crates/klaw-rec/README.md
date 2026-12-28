# klaw-rec

문장층 분석(`ksem-front`) 결과에서 규범·수량·정의·기한·법률유보(typing) 검사 레코드와 통계를 추출하고 `OUT/shards/{norm,qty,def,dl}-NN.jsonl` 샤드를 기록하는 순수 Rust 크레이트입니다 (`klaw-lean4#180`).
구 파이썬 5단계 레코드 추출기(현재 퇴역)와 키, 키 순서, 값, 형, 샤드 바이트까지 동일한 결과를 생성합니다.

결정적 코드만 씁니다. 파이프라인에 파이썬이나 LLM 은 없습니다.

## 옮긴 것 (구 파이썬 대비 매핑 기록)

- `law_records` 와 그 도우미: `resolve_anaphora`, `fold_items`, `deadlines`, `exc_atom`, `norm_np`, `canon`,
  `sort_conj`, `cond_atom`, `cond_lits`, `lemma`, `unref`, `deleg_atoms`, `quantities_ex`(+ `mask_nonbounds`,
  `QTY_DROPPED` 법령별 증가분), `UnionFind`
- `_stats`, `def_flow`, `ksem_label`, `new_stats`
- `law_ctx`, `family_key`, `level_of`, `_SKIP_TITLE_RX`
- `shard_of`, `_dumps_bytes_line`(orjson 호환 출력), 샤드 줄 쓰기(법령 순서, norm → qty → def → dl), 단독 레코드 캐시(`--rec-dir`·`src/recpkl.rs`), 그리고 `klaw-sem run --rec-ver` 용 단일 매니페스트 + Zstd 세그먼트 Pack(`src/segpack.rs`: `_sem_rec_manifest.bin` + `_rec_blobs.pack`, 법령별 `LawKnpSig` 및 `<10%` 스트리밍 CoW 병합, `#36`)

역할 분담: 문장 파싱은 `klaw-parser` 의 `ksem-front`, 명사구 형태소·CYK 분석은 `klaw-parser` 의 `klaw-knp`(`--kiwi-model` 지정 시 라이브러리로 직접 호출), 전체 문장층 오케스트레이션·커버리지·준용 전파·위임 사슬은 [`crates/klaw-sem`](../klaw-sem/README.md), 7단계 샤드 검사는 [`crates/klaw-norm`](../klaw-norm/README.md) 이 담당합니다.

## 빌드

```bash
# 워크스페이스 루트(klaw-verify/)에서 빌드 및 시험
cargo build --locked --release -p klaw-rec
cargo test --locked -p klaw-rec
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
  - `err` 가 실린 줄은 처리하지 않고 건너뛰며, `law` 가 `null` 인 줄도 건너뜁니다. 건너뛴 줄도 출력에
    `id: null`, `recs: null`, `err: "laws …: 건너뛰었습니다"` 행으로 남기고(입력 줄 수와 출력 행 수를 맞춤),
    마지막 줄의 `skipped=N (err=A, null=B)` 로도 보고합니다. 건너뛴 줄이 있으면 종료 코드 1입니다.
  - 같은 `id` 가 두 번 나오면 두 번째부터는 그 줄을 `err` 로 내고 처리하지 않습니다(샤드 중복과 레코드 캐시 병렬 쓰기 방지).
  - `id` 는 파일 이름으로 쓸 수 있어야 합니다(`[A-Za-z0-9_.-]`, 120자 이하, `.` 으로 시작하지 않음). 아니면 그 법령은 오류입니다.
- `--sem-dir`: `OUT/sem/<id>.jsonl`(첫 줄 `_meta`, 그다음 IR 한 줄씩). 다음이 모두 맞아야 그 법령을 처리합니다(klaw-sem `read_cache_state` 와 같은 기준).
  - `_meta` 가 `true` (참값 `1`·`"x"` 는 받지 않음)
  - 법령의 `sha256` 이 있고 `_meta.sha256` 과 같음 — 해시가 없는 법령은 다른 법령의 캐시를 받아들이지 않고 오류입니다.
  - `_meta.version` 이 `--sem-version` 과 같음(`--sem-version` 은 필수)
  - `_meta.rows` 가 음이 아닌 정수이고, 줄 경계(마지막 `\n`)로 끝난 본문 줄 수와 같음 — 잘린 캐시를 거부합니다.
  - `_meta.ast` 가 `law_input_sig(law)` 와 같음 — 다른 입력의 캐시를 거부합니다.
  - `volatile` 표지가 켜졌는데 조문 색인(`arts`)이 없는 옛 캐시가 아님. `arts` 색인이 있으면 항목별 행 수 합이 `rows` 와 같아야 합니다(빈 색인·잘린 색인 거부).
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

- `--out`: 법령마다 한 줄, 입력 순서대로 `{"id", "st", "recs": [norms, qtys, defs, typing, dls], "qty_dropped", "local_reserve", "err"}`.
  오류 행은 `recs`·`qty_dropped`·`local_reserve` 가 `null` 이라 정상 0건 법령(`recs: [[],[],[],[],[]]`)과 모양으로 구분됩니다.
  `qty_dropped`·`local_reserve` 는 `st` 안(`qty_drop`·`local_reserve`)에도 있고 줄에도 실려 `recs` 만 읽는 소비자가 잃지 않습니다.
  `st` 는 `_stats` 결과에 `qty_drop` 을 넣고 `examples` 를 dict 로 바꾼 것(`_worker` 가 돌려주는 것)이며,
  Counter 는 `[[열쇠, 수], …]`(처음 센 순서, 튜플 열쇠는 배열)입니다. 열쇠의 같음은 파이썬 dict 를 따릅니다
  (`1`·`1.0`·`true` 는 같은 열쇠). `st.expired` 는 만료 표지가 붙은 레코드 수입니다(`norm`·`qty`·`def`·`deadline`·`typing`).
  파이썬 Counter 로 되돌리려면
  `Counter({tuple(k) if isinstance(k, list) else k: n for k, n in pairs})`. 레코드 안의 튜플(`conds` 의
  `(원자, 부정)`)은 JSON 배열입니다(orjson 샤드와 같음).
- `--rec-dir DIR --rec-ver JSON`: 레코드 캐시(`DIR/<id>.pkl`)를 쓰고, 색인 `DIR` 의 부모 폴더 `_rec_index.pkl` 에
  `(ver_key, {id: (sha, csig, sig)})` 항목을 갱신합니다. `sig` 는 klaw-sem 과 같은 계산(`law_input_sig` + `|opt:` + 옵션 서명)이라
  단독 실행이 쓴 레코드 파일을 본 경로가 재사용합니다. 시행 전(`future`) 조문이 있는 volatile 법령은 캐시·색인에 쓰지 않습니다.
  색인이 손상되면 "rec index 경고"를 찍고 새로 씁니다. `--rec-ids` 로 일부만 쓸 때도 쓴 항목만 색인에 올립니다.
  색인 읽기-수정-쓰기는 klaw-sem 과 같은 `_rec_index.lock` 잠금 아래에서 합니다.
- `--shards`: 임시 폴더에 모아 두었다가 전부 성공했을 때만 바꿔 끼웁니다. 교체는 옛 `*.jsonl`(확장자 대소문자 무시)을
  백업 폴더로 옮긴 뒤 새 파일을 넣는 순서이며, 중간 실패 시 옛 샤드를 복원하고 스테이징을 보존합니다.
  오류·건너뛴 줄이 하나라도 있으면 샤드는 건드리지 않습니다(부분 결과로 완전한 샤드를 덮지 않음). 이름이 `*.jsonl` 인 폴더가 있으면
  처리 전에 확인해 종료 코드 2로 끝납니다.
- 법령 단위 병렬(rayon, `--jobs`), `--window`(기본 jobs×4) 개씩 읽고 바로 내보내므로 말뭉치 전체를 들지 않습니다.
  sem 파일이 큰 법령(수십 MB)이 있어 창을 작게 둡니다. 창 크기만큼 미리 할당하지는 않습니다.
- 산출물을 지우는 순서: 입력(`--laws`·`--chains`·`--knp`·`--rec-ids`)을 모두 연 뒤에 처리합니다. `--shards` 는 임시 폴더에 모아 두고 전부 성공했을 때만 백업-교체-복원 순서로 바꿔 끼우며, `--out` 은 임시 파일에 써서 성공(또는 부분 성공)에만 rename 합니다.
  입력 경로 오타로 기존 산출물이 먼저 사라지지 않습니다. 다만 `--knp-templates`·`--knp-collect` 는
  본 출력을 다 쓴 뒤에 쓰므로, 그 쓰기가 실패하면 본 출력과 함께 종료 코드 2가 나갑니다.

종료 코드

- `0`: 모든 입력 법령을 오류·건너뛴 줄 없이 처리했습니다.
- `1`: 일부 또는 전부 실패. 법령별 오류가 있거나(`errors=`), 건너뛴 줄이 있거나(`skipped=`), 쓸 수 있는 법령이 없습니다.
  전부 실패(`n_laws == 0` 또는 `n_err == n_laws`)면 옛 `--out` 을 덮지 않고, 부분 성공이면 오류 행이 담긴 `--out` 을 남기고 샤드는 바꾸지 않습니다.
- `2`: 인자·입력·출력 파일 오류(패닉 대신 메시지).


## 환경변수

| 환경변수 | 참조 위치 | 설명 |
|---|---|---|
| `KLAW_REC_PACK_CHUNK_BYTES` | `src/segpack.rs` | `_rec_blobs.pack` 의 Zstd 청크 분할 목표 비압축 바이트 크기 (`64..=67108864`, 기본 `262144`) |

또한 `--kiwi-model` / `--kiwi-lib` 옵션으로 인라인 명사구 분석을 활성화하면 내장 `klaw-knp` 라이브러리가 `KLAW_KIWI_LIB`, `KLAW_KIWI_MODEL`, `KLAW_KNP_CACHE`, `XDG_CACHE_HOME`, `HOME`, `KLAW_GPU_BIN` 을 참조합니다.

## 현행 검증

구 파이썬 대조 스크립트(`compare.py`)는 순수 Rust 워크스페이스 전환과 함께 퇴역했습니다. 현행 검증은 아래 명령으로 수행합니다.

```bash
cargo test --locked -p klaw-rec
bash scripts/check.sh
```

## 역사적 포팅 동치 대조 기록 (2026-12-09 스냅샷)

> 아래 표와 수치는 구 파이썬 레코드 추출기를 Rust `klaw-rec` 로 이관할 당시(2026-12-09 스냅샷) 퇴역한 대조 하네스로 측정한 역사적 기준 기록입니다.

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

## 파이프라인 연동 (v2 순수 Rust)

현행 v2 파이프라인에서는 [`crates/klaw-sem`](../klaw-sem/README.md) 이 `klaw-rec` 를 라이브러리로 직접 링크해 법령 단위로 문장 분석(`ksem-front`), 명사구 분석(`klaw-knp`), 레코드 추출·샤드 기록(`klaw-rec`)을 한 프로세스 안에서 일괄 수행합니다.
