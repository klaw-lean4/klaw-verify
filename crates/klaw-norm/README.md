# klaw-norm

7단계 규범 IR 샤드 검사(`OUT/shards/{norm,qty,def,dl}-NN.jsonl` → 양립 불가 충돌·해소 쌍·수량/정의/기한 Farkas 충돌·그룹화)를 수행하는 순수 Rust 크레이트입니다 (`klaw-lean4#180`).
구 파이썬 `run_checks`·`group_conflicts`(현재 퇴역)와 키, 키 순서, 값, 형, 줄 순서까지 동일한 산출물을 생성합니다.

결정적 코드만 씁니다. 파이프라인에 파이썬이나 LLM 은 없습니다.
지원 범위는 Unix 입니다(파일 잠금 `flock`·`read_exact_at` 사용, 비Unix 에서는 `compile_error` 로 드러납니다).
샤드 파일이 네 종류 모두 없어도 레코드 0건인 입력으로 보아 빈 산출물을 내되, 부재 종류를 `check_stats.json` 의 `missing_shard_kinds` 에 남기고 경고를 찍습니다(샤드 디렉터리 자체가 없으면 실패). 규범 레코드의 `expired` 는 생산자 표기인 `[연, 월, 일]` 배열과 `YYYY-MM-DD`·`YYYYMMDD` 문자열을 받아 실제 날짜인지 검사하고 `YYYY-MM-DD` 로 정규화합니다.
샤드 줄의 중복 키(중첩 객체·이스케이프 표기 포함), 법령·조·항·`idx`·`item`(`law`·`art`·`para`·`idx`·`item`) 타입 오류, 정의 레코드의 `scope`/`scope_key` 불일치, 하드링크 중복 샤드, 실행 중 입력 세대(`ctime` 포함) 변경은 명시 오류로 멈춥니다. 같은 출력 디렉터리로 동시 실행하면 실행 전체를 잠금으로 직렬화하고, 실패 시 임시 디렉터리를 지우며(되돌리기 자체가 실패하면 백업을 보존), 충돌 묶기(`group_conflicts`)는 후보 전체에 걸쳐 법령 ID 와 이름의 대응을 검사합니다. 정의 충돌에서 변형을 6개만 낼 때는 건수 많은 변형부터 고르고 변형 안 대표도 내용 기준으로 정하며, 빠진 변형이 있으면 `variants_omitted_members` 에 빠진 변형의 건수 합을 남깁니다.

## 옮긴 것 (구 파이썬 대비 매핑 기록)

구 규범 검사기 기준 이관 범위:

- `run_checks`, `_check_shard_task` (작업 순서: norm, qty, def, dl 각각 파일 이름순. 통계는 샤드 순서로 합침)
- `check_norm_shard` 와 도우미: `sig`, `compatible_sig`, `resolved`, `ref_points_to`, `fit_atom`, `deleg_atom`,
  `with_deleg`, `deleg_basis`, `cited_parent_arts`, `covers_detail`, `qual_template`, `qual_window`, `window_witness`,
  `quantities`, `quantities_ex`, `mask_nonbounds`, `brief`, `ksem_label`, `size_bucket`
- `check_qty_shard` (`frac`, `SCOPED_QTY`, `BODY_RX`), `check_def_shard` (`norm_def_body`, `difflib.SequenceMatcher`
  의 `real_quick_ratio`·`quick_ratio`·`ratio`, autojunk 포함), `check_dl_shard` (`analysis.negative_cycle`,
  `diff_to_lin`, `farkas_ok`)
- `group_conflicts` (`pair_group` 번호 매기기 포함)

## 빌드

```bash
# 워크스페이스 루트(klaw-verify/)에서 빌드 및 시험 (Unix 전용: flock, read_exact_at 사용)
cargo build --locked --release -p klaw-norm
cargo test --locked -p klaw-norm
```

## 쓰기

```bash
target/release/klaw-norm check --shards OUT/shards --out DIR [--cache-dir CACHE] [--jobs N] [--full]
target/release/klaw-norm probe-qty   < strings.jsonl
target/release/klaw-norm probe-ratio < pairs.jsonl
```

`DIR` 에 쓰는 파일 (줄 순서 = 파이썬 목록 순서):

| 파일 | 파이썬 |
|---|---|
| `conflicts.jsonl` | `dump("conflicts.jsonl", conflicts, ("a_full", "b_full"))` (`pair_group` 포함) |
| `conflict_groups.jsonl` | `dump("conflict_groups.jsonl", group_conflicts(conflicts))` |
| `resolved.jsonl` | `dump("resolved.jsonl", res_pairs, ("a_full", "b_full", "g_full", "s_full"))` |
| `quantity_conflicts.jsonl`, `definition_conflicts.jsonl`, `farkas_conflicts.jsonl` | `qconf`, `dconf`, `fconf` |
| `check_stats.json` | 건수, `conflict_counts`(`coverage.json` 의 `conflicts`: `"등급/종류/범위"`, 처음 나온 순), `group_size`(`{str(k): v}`, 처음 나온 순), `sig_pairs`, `capped_pairs`, 그리고 `qual_order_ambiguous`·`max_group`(아래) |
| `--full` 일 때 `conflicts.full.jsonl` | `json.dumps(c)` (a_full·b_full·pair_group 포함, `emit_checks` 용) |
| `--full` 일 때 `resolved.full.jsonl` | `json.dumps(r)` (`*_full` 포함) |
| `--full` 일 때 `certs.jsonl` | `json.dumps([a, b])` (무모순 인증서 쌍) |

`typing.jsonl` 은 `klaw-sem` 이, `fines.jsonl` 은 `klaw-num fines` 가, Lean 정리 방출(`emit_checks`)은 `klaw-lean4` 의 `klaw-emit` 이 담당하며 `klaw-build` 가 `--full` 산출물을 이어받아 전체 파이프라인을 구동합니다.
`[7 check]` 로그의 큰 그룹 3개(`pair_label`)는 `conflict_groups.jsonl` 에서 `members` 로 골라 만듭니다.

## 메모리 설계

- 샤드 파일을 한 번 훑어 그룹 열쇠(`(fam, subj, act)` 등, orjson 이 쓴 JSON 원문)별 줄 자리(오프셋)만 모읍니다.
  그다음 그룹마다 그 줄만 다시 읽습니다. 한 줄짜리 그룹과 긍정·부정이 함께 없는 그룹은 `mod` 만 읽고 넘어갑니다.
  메모리는 (샤드 줄 수 × 12바이트) + 가장 큰 그룹 하나입니다.
- 쌍(충돌 후보, 해소 쌍, 인증서)은 만들자마자 샤드별 임시 파일에 씁니다. 파이썬은 해소 쌍을 `|A|×|B|` 개 dict 로
  쥐는데(아래 측정: 그룹 크기의 제곱으로 늚), 여기서는 쌓지 않습니다.
- 샤드는 rayon 으로 `--jobs` 개씩 병렬로 돌고, 끝난 뒤 샤드 순서대로 이어 붙여 파이썬 순서와 같게 합니다.
- `group_conflicts` 는 후보마다 옆 기록(`side`) 한 줄만 읽어, 그룹마다 건수·등급·항 쌍과 대표·첫 후보의 옆 기록 자리만 쥡니다.
  대표 요약(`rep.a`, `rep.b`)과 x·y 이름은 쓸 때 그 자리를 다시 읽습니다. 후보마다 남는 것은 그룹 번호(4바이트)뿐입니다.
  `pair_group` 은 정렬 뒤 두 번째 훑기에서 줄 끝에 붙입니다.

## 환경변수

| 환경변수 | 참조 위치 | 설명 |
|---|---|---|
| `KLAW_NORM_CACHE_DIR` | `src/main.rs`, `src/bucket_cache.rs` | `--cache-dir` 미지정 시 사용할 64-버킷(`00..63`) 결정적 결과 캐시(`<cache>/norm/bucket_<b>_<sig>.pack`) 디렉터리 |
| `KLAW_NORM_TIME` | `src/norm.rs` | `1`/`true`/`yes`/`on` 설정 시 norm 샤드별 검사 소요 시간을 stderr 에 기록(`0`/`false`/`off` 는 비활성) |
| `KLAW_GPU_FORCE_CPU` | `src/cert.rs` | `1` 설정 시 GPU SAT 인증 보조 프로세스를 비활성화하고 CPU 경로 사용 |
| `KLAW_GPU_BACKEND`, `KLAW_GPU` | `src/cert.rs` | GPU 백엔드 제어 (`off`/`0`/`false`/`cpu` 설정 시 비활성화; `KLAW_GPU_BACKEND` 우선) |
| `KLAW_GPU_BIN` | `src/cert.rs` | `klaw-gpu` 보조 실행 파일 경로 직접 지정 |

## 현행 검증

구 파이썬 대조 스크립트(`compare.py`)는 순수 Rust 워크스페이스 전환과 함께 퇴역했습니다. 현행 검증은 Rust 단위·통합 시험 및 `probe-qty`·`probe-ratio` 하위 명령으로 수행합니다.

```bash
# 단위·경계·판단 보류(abstained) 시험
cargo test --locked -p klaw-norm

# 수량 한정어 추출 프로브
printf '"30일 이내에"\n' | cargo run --locked -p klaw-norm -- probe-qty

# 워크스페이스 전체 검증
bash scripts/check.sh
```

## 역사적 포팅 동치 대조 기록 (2026-12-09 스냅샷)

> 아래 표와 수치는 구 파이썬 규범 샤드 검사기를 Rust `klaw-norm` 으로 이관할 당시(2026-12-09 스냅샷) 퇴역한 대조 하네스로 측정한 역사적 기준 기록입니다.

| 샤드 묶음 | 내용 | 결과 |
|---|---|---|
| `tests/samples/{sample, sample_ext, sample_checks, sample_tax, equiv, sample_admrul}` 와 그 합 | 손으로 쓴 견본 | 불일치 0 |
| law 40개마다 1개(141), admrul 40개마다 1개(610), ordin 2000개마다 1개(82, 문맥 law 표본) | 말뭉치 | 불일치 0 |
| law 가족 표본(가족 이름 md5 % 12 == 0, 481개) | 법률·시행령·시행규칙 한 가족째 | 불일치 0 |
| 위 law 가족·admrul 표본의 변형(fam 하나로, act 를 동사만으로, qty 주어·행위 하나로) | 그룹을 키운 시험 샤드 (최대 그룹 508, 해소 쌍 34,720) | 불일치 0 |
| 합성 8,000건 (다른 법령 특칙 인용, 수치 한정어, 위임, 단서 조합) | `RESTRICT_WIN`(증인 값)·`상대 법령 조문`·`DELEG` 경로 | 불일치 0 |
| 한 그룹 250·500·1000건 | 규모 시험 | 불일치 0 |

합계 `cases=647732 mismatches=0`. 문자열 시험: `--qty-probe` 98,007개 문자열 불일치 0, `difflib` 무작위 3,000쌍
(길이 0~900, 200 이상의 autojunk 포함) 불일치 0.

## 측정 (2026-12-09 포팅 당시 기록, `/usr/bin/time -f "%e s %M KB"`, MemoryMax=3G)

구 파이썬(`run_checks` + `group_conflicts` + `dump_jsonl`)과 Rust `klaw-norm check` 의 당시 비교 측정치입니다.
파이썬 `--jobs 2` 의 `%M` 은 가장 큰 한 프로세스의 RSS 입니다(작업자 합이 아님).

| 샤드 묶음 | jobs | 파이썬 | Rust |
|---|---:|---:|---:|
| law 가족 표본 (72MB, 해소 41) | 1 | 0.69 s, 37 MB | 0.34 s, 7.6 MB |
| | 2 | 0.41 s, 37 MB | 0.21 s, 11 MB |
| admrul 표본 | 1 | 0.34 s, 37 MB | 0.13 s, 5.7 MB |
| 동사 변형 (62MB, 해소 34,720, 충돌 2,286) | 1 | 2.28 s, 91 MB | 0.67 s, 11 MB |
| | 2 | 1.96 s, 91 MB | 0.67 s, 13 MB |
| 한 그룹 500건 (해소 47,309) | 1 | 1.95 s, 104 MB | 0.38 s, 11 MB |
| 한 그룹 1000건 (해소 179,925) | 1 | 6.40 s, 272 MB | 1.47 s, 16 MB |
| 한 그룹 2000건 (해소 697,447) | 1 | 23.5 s, 911 MB | 5.1 s, 26 MB |

파이썬의 샤드 메모리는 그룹 크기에 대해 제곱으로 늡니다: 해소 쌍(`res_pairs`)이 서명 쌍마다 `|A|×|B|` 개 dict
(요약 두 개 포함)로 쌓이고, 해소 쌍 하나에 약 1.3KB 가 듭니다. 충돌 후보는 서명 쌍마다 `PAIR_CAP`(20)으로 막히지만
해소 쌍에는 상한이 없습니다. 실제 말뭉치 표본에서는 그룹이 작아(최대 75) 이 효과가 작았고, 큰 그룹이 실제로 있는지는
전체 빌드의 샤드로 확인해야 합니다. Rust 는 쌍을 쌓지 않으므로 그룹 크기와 거의 무관합니다(남는 것은 후보마다 4바이트).

## 맞춘 파이썬 의미 (함정)

- **`\s`, `\d`**: 정규식은 파이썬 `str.isspace()`(U+001C~U+001F 포함)와 `isdecimal`(Unicode 15.0) 판정 표(`src/pytables.rs`)로 만든 글자 묶음으로 바꿔 씁니다. `int()`·`Fraction()` 은 유니코드 십진 숫자의 값을 그 표로 읽습니다(`٣٠일` = 30일). 큰 수는 BigInt·BigRational.
- **`str.split()`·`strip()`·`re.sub(r"\s+", "")`**: 같은 공백 표.
- **`PERIOD_AFTER.match(text, pos)`**: 자리에 붙인 `^` 로, **`PERIOD_BEFORE.search(text, 0, end)`** 의 `$` 는
  `\s*` 가 끝 줄바꿈을 먹으므로 `\z` 와 같습니다.
- **정규식 의미**: 쓰는 정규식에 앞보기·뒤보기·역참조가 없어(`DELEG_RX` 의 뒤보기는 검사 단계에서 쓰지 않음) Rust `regex`
  의 leftmost-first 가 파이썬과 같은 일치를 냅니다.
- **`set` 순서**: `covers_detail` 은 `set(pos_qual)` 을 돌며 틀(template)과 단위가 같은 첫 한정어에서 멈춥니다. 그런 한정어가
  둘 이상이면 파이썬 결과(`resolved.jsonl` 의 `win.pos`, `win.wa`)가 `PYTHONHASHSEED` 에 따라 바뀝니다
  (`covers_detail(['30일이내에','60일이내에'], ['10일이내에'])` 의 `pos` 가 seed 0 이면 30일, 1 이면 60일).
  Rust 는 목록에 처음 나온 순서로 돌고, 후보가 둘 이상인 경우를 `check_stats.json` 의 `qual_order_ambiguous` 로 셉니다.
  말뭉치 표본에서는 0건이었고, 합성 샤드에서는 140건이었지만 출력에 닿지 않았습니다(증인이 `only_numeric` 이 아닐 때만 생김).
- **`dict` 열쇠 순서**: `{"a","b","why",…}`, `a_full`/`g_full` 위치, `marker`, `win` 의 키 순서, `group_conflicts` 의
  `{"pair_group", "schema", **G, …}` 순서를 그대로. `with_deleg` 는 `{**n, "conds": …}` 이라 키 순서가 그대로이고 튜플은 배열.
- **`Counter`**: `group_size`·`conflict_counts` 는 처음 나온 순서. 병렬 경로의 `Counter.update` 도 샤드 순서라 같습니다.
- **`sorted`·정렬**: 그룹 정렬 `(등급, -건수, 첫 번호)`, `para_pairs` 는 정수 쌍의 사전식, 법령 ID 는 코드포인트 순(UTF-8 바이트 순과 같음).
- **`//`·`%`**: `ksem_label` 은 바닥 나눗셈(`div_floor`, `mod_floor`).
- **`text[:240]`**: 코드포인트 단위.
- **참거짓**: `bool(a.get("obj_raw"))`, `a.get("overrides")`, `truncated`, `anaph_res`, `hi`(빈 목록도 None 취급) 를 파이썬 규칙대로.
- **`difflib`**: `b2j` 와 autojunk(길이 200 이상이면 `n//100 + 1` 번 넘게 나온 글자를 뺌), 인기 글자도 양옆 늘리기에서는 쓰는 것,
  `_calculate_ratio` 의 빈 길이 = 1.0, `2 * min(…) < 0.9 * (…)` 의 정수·실수 비교.
- **`json.dumps(ensure_ascii=False)`**: `", "`·`": "` 구분자, 제어 문자 `\u00XX`(소문자), `\b`·`\f`, 실수는 파이썬 `repr`(샤드에는 실수가 없음).
  샤드는 orjson 이 쓴 것이고, 같은 값이면 같은 원문이라 그룹·서명 열쇠로 JSON 원문을 씁니다.

## 역할 경계 및 입력 전제 (v2 순수 Rust)

- Lean 생성(`emit_checks`)은 `klaw-lean4` 의 `klaw-emit`, 과태료 상한 검사는 [`crates/klaw-num`](../klaw-num/README.md), `typing` 후보 수집은 [`crates/klaw-sem`](../klaw-sem/README.md) 이 맡으며 `klaw-build` 가 각 단계를 직접 연결합니다.
- 샤드 레코드 형이 규격과 어긋나면(`law` 가 문자열이 아님, `conds` 원소가 `[문자열, 참거짓]` 이 아님, `w` 가 실수 등) 침묵 통과하지 않고 사유를 적고 비-0 종료 코드로 멈춥니다. `True == 1` 같은 이종 타입 동등은 허용하지 않습니다.
