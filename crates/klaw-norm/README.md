# klaw-norm

`ksem/ksemcheck.py` 의 7단계 규범 IR 검사(샤드 검사)를 Rust 로 옮긴 것입니다 (#180).
입력은 `run_sem` 이 쓴 `OUT/shards/{norm,qty,def,dl}-NN.jsonl`, 출력은 `run_checks` 가 돌려주는 튜플
(`conflicts, res_pairs, certs, qconf, dconf, fconf, st`)과 `group_conflicts` 결과를, `stage_norm_checks`
(`ksem/klawc.py`)가 쓰는 파일 모양 그대로 냅니다. 파이썬과 키, 키 순서, 값, 형, 줄 순서까지 같습니다.

결정적 코드만 씁니다. 파이프라인에 LLM 은 없습니다.
지원 범위는 Unix 입니다(파일 잠금 `flock`·`read_exact_at` 사용, 비Unix 에서는 `compile_error` 로 드러납니다).
샤드 파일이 네 종류 모두 없어도 레코드 0건인 입력으로 보아 빈 산출물을 내되, 부재 종류를 `check_stats.json` 의 `missing_shard_kinds` 에 남기고 경고를 찍습니다(샤드 디렉터리 자체가 없으면 실패). 규범 레코드의 `expired` 는 생산자 표기인 `[연, 월, 일]` 배열과 `YYYY-MM-DD`·`YYYYMMDD` 문자열을 받아 실제 날짜인지 검사하고 `YYYY-MM-DD` 로 정규화합니다.
샤드 줄의 중복 키(중첩 객체·이스케이프 표기 포함), 법령·조·항·`idx`·`item`(`law`·`art`·`para`·`idx`·`item`) 타입 오류, 정의 레코드의 `scope`/`scope_key` 불일치, 하드링크 중복 샤드, 실행 중 입력 세대(`ctime` 포함) 변경은 명시 오류로 멈춥니다. 같은 출력 디렉터리로 동시 실행하면 실행 전체를 잠금으로 직렬화하고, 실패 시 임시 디렉터리를 지우며(되돌리기 자체가 실패하면 백업을 보존), 충돌 묶기(`group_conflicts`)는 후보 전체에 걸쳐 법령 ID 와 이름의 대응을 검사합니다. 정의 충돌에서 변형을 6개만 낼 때는 건수 많은 변형부터 고르고 변형 안 대표도 내용 기준으로 정하며, 빠진 변형이 있으면 `variants_omitted_members` 에 빠진 변형의 건수 합을 남깁니다.

## 옮긴 것

`ksem/ksemcheck.py`:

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
source ~/.cargo/env
cd rust/klaw-norm
cargo build --release -j 2      # 공용 서버에서는 메모리 상한(systemd-run ... MemoryMax) 아래에서
cargo test --release -j 2
```

## 쓰기

```bash
target/release/klaw-norm check --shards OUT/shards --out DIR [--jobs N] [--full]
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

`typing.jsonl`, `fines.jsonl`, `coverage.json` 의 나머지, Lean 생성(`emit_checks`)은 이 크레이트가 하지 않습니다.
`emit_checks` 는 지금 전체 레코드를 메모리 목록으로 받으므로, 파이썬 쪽이 `--full` 파일을 읽어 넘기거나
(그러면 그 단계의 메모리는 그대로), `emit_checks` 를 줄 단위로 읽게 고쳐야 메모리 이득이 끝까지 갑니다.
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

## 파이썬과 견주기

```bash
python3 rust/klaw-norm/compare.py [--jobs N] OUT...         # OUT/shards 가 있는 빌드 출력
python3 rust/klaw-norm/compare.py --qty-probe OUT...        # 샤드의 숫자 든 문자열마다 qual_template·quantities_ex·qual_window
python3 rust/klaw-norm/compare.py --py-only [--jobs N] OUT  # 파이썬만 (stage_norm_checks 와 같은 일, 메모리 재기용)
```

파일마다 줄 수, 줄마다 디코드한 값(첫 차이의 JSON 경로)과 `json.dumps(…, ensure_ascii=False)` 바이트,
`check_stats.json` 과 파이썬 통계를 견줍니다. 불일치가 있으면 종료 코드 1. `kiwipiepy` 가 사용자 site 에 있으므로 `-I` 없이 돌립니다.
`klaw-norm probe-qty`, `klaw-norm probe-ratio` 는 대조용 하위 명령입니다(표준 입력의 JSON 한 줄씩).
`KLAW_NORM_TIME=1` 이면 norm 샤드마다 걸린 시간을 표준 오류에 찍습니다.

## 견준 결과

샤드는 파이썬 파이프라인(`klawc.py all --no-lean --jobs 2`, sem 포함)으로 만들었습니다. 말뭉치(2026-12-09 스냅샷)
표본은 저장소에 넣지 않습니다.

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

## 측정 (공용 서버, `/usr/bin/time -f "%e s %M KB"`, MemoryMax=3G)

파이썬은 `compare.py --py-only`(`run_checks` + `group_conflicts` + `dump_jsonl`), Rust 는 `klaw-norm check`.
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

- **`\s`, `\d`**: 정규식은 파이썬 `str.isspace()`(U+001C~U+001F 포함)와 `isdecimal`(파이썬 Unicode 15.0. Rust `regex` 의 `\d` 는
  유니코드 판이 다를 수 있음) 표로 만든 글자 묶음으로 바꿔 씁니다(`gen_tables.py` → `src/pytables.rs`). `int()`·`Fraction()` 은
  유니코드 십진 숫자의 값을 그 표로 읽습니다(`٣٠일` = 30일). 큰 수는 BigInt·BigRational.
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

## 아직 안 한 것·전제

- `emit_checks`(Lean 생성), `kfine.check_fines`, `typing` 은 옮기지 않았습니다. 파이썬 통합(`stage_norm_checks` 에서 이 바이너리를 부르기)은 다른 작업입니다.
- 레코드 형이 파이썬 빌드가 쓰는 것과 다르면(예: `law` 가 문자열이 아님, `conds` 원소가 `[문자열, 참거짓]` 이 아님, `w` 가 실수)
  파이썬이 `TypeError`·`KeyError` 를 낼 자리에서 여기서는 이유를 적고 멈춥니다. `True == 1` 같은 형 섞인 동등은 따로 맞추지 않았습니다.
