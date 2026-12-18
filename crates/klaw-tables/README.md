# klaw-tables

빌드 `tables` 단계(`ksem/klawc.py` `stage_tables`, 출력 `[4c equiv]`·`[4c cap]`·`[4d mirror]`·`[4f amend]`·`[4b tax]`) 가운데
`[4b tax]`·`[4c equiv]`·`[4d mirror]`(`run`)와 `[4f amend]`(`amend`, kamend_impact)를 Rust 로 옮긴 것입니다. 출력은 파이썬과 바이트까지 같습니다.
`[4c cap]`(`ksem/kcap.py`)은 `rust/klaw-num` 몫이다. `klawc._tables_rust` 가 셋(`klaw-tables run`, `klaw-num caps`,
`klaw-tables amend`)을 불러 tables 단계 전체를 파이썬 없이 돌린다.

## 옮긴 것

| 파이썬 | Rust |
|---|---|
| `ktax.py`: `krw`, `_small`, `rate`, `parse_range`, `norm_formula`, `parse_formula`, `boxes`, `rows_of`, `_join`, `_closed`, `_opens`, `read_table`, `scaled`, `value`, `check`, `fmt`, `lead`, `scan`, `lean_row`, `emit`, `run` | `src/ktax.rs` |
| `kequiv.py`: `table_key`, `normalize_form`, `classify_relation`, `row_contains`, `table_value`, `_row_corresponds`, `_candidates`, `compare_tables`, `scan`, `emit`, `run` (`PAIR_SPECS` 는 `gen_specs.py` 가 `src/specs.rs` 로 옮김) | `src/kequiv.rs` |
| `kamend_impact.py`: `lname`, `is_national`, `_article`, `_article_text`, `_local_articles`, `_frac`, `_base_item`, `scan`, `_lean_pos`, `emit`, `run`. `kamend.py`: `artnum`, `_location`, `parse_amendments_detailed`, `_number`, `numeric_replacements` | `src/kamend.rs` (`klaw-tables amend`) |
| `kmirror.py`: `title_key`, `_citation`, `_role`, `extract_numbers`, `law_numbers`, `corr`, `raw_text`, `article_text`, `cited`, `_context_key`, `_matches_at_position`, `comparison_candidates`, `scan`, `fmt`, `lean_item`, `emit`, `run` (`number_roles.jsonl` 포함) | `src/kmirror.rs` |
| `klawc.py`: `units`, `HEADING`, `artlabel`, `lean_ident`, `lean_doc`, `write_if_changed`, `_prune_stale_lean` | `src/law.rs`, `src/lean.rs` |
| `stage_tables` 의 통계(출력 줄에 쓰는 수) | `src/main.rs` (표준 출력 JSON) |

## 쓰는 법

```bash
cargo build --release -j 2
target/release/klaw-tables run --laws LAWS.jsonl --out OUT [--no-lean] [--jobs N]
```

- `LAWS.jsonl`: 한 줄에 법령 dict 하나(`b.laws` 순서 그대로). `klaw-xml parse` 의 `{"file","law","err"}` 줄도 받는다
  (`law` 가 null 이면 건너뜀). 읽는 칸은 `id`, `name`, `context`, `effective`, `articles[].{code,title,text,deleted,paras[].{no,text,deleted,items[].{no,text,subs[].{no,text}}}}` 뿐이다.
  `-` 이면 표준 입력.
- `OUT` 에 쓰는 것: `brackets.jsonl`, `equiv.jsonl`, `number_roles.jsonl`, `mirrors.jsonl`, 그리고 `--no-lean` 이 아니면
  `lean/KLawC/Brackets/L*.lean`, `lean/KLawC/Equivs/P*.lean`, `lean/KLawC/Mirrors.lean` (내용이 같으면 건드리지 않고,
  `Brackets/`·`Equivs/`·`Mirrors.lean` 의 낡은 `.lean` 은 지운다).
- 표준 출력 한 줄 JSON: `tax`(tables, read, rows, row_failed, faults, box_problems), `tax_grades`([["A/bracketGap", n], ...] 정렬),
  `equiv`(pairs, ok, counterexample, hold), `mirror`(kmirror 의 st 전부와 numberRoles), `tmods`, `emods`, `mmods`,
  `input`(lines, laws, err, context, dup_name, dup_id, unknown_keys, code_problems, empty_law), `lean_stale`(이번 `--no-lean` 실행에서 갱신되지 않고 남은 Lean 모듈 수).
- 파이썬이라면 처리되지 않은 `ValueError` 로 빌드가 멈출 자리(예: 구간 칸의 `1.5원 이하`)에서는 `ValueError: …` 를 찍고 2 로 끝난다.

### 입력·인자·산출물 경계 (#765)

- **법령 줄은 꼴을 먼저 확정한다.** `law` 키가 있는 줄만 래퍼로 보고, 없으면 법령 dict로 읽는다. 어느 쪽으로도 읽히지 않는 줄은
  버리지 않고 `입력 N번째 줄: …` 사유로 멈춘다(종료 코드 2). 스키마 위반(`articles` 가 배열이 아님, `name`·`text` 누락, `code` 가 문자열,
  같은 키 중복), `id` 가 문자열도 i64 정수도 아님, 본문이 전부 빈 골격인데 `context` 가 아님(`context` 오타 경로)이 여기 들어간다.
- `context`·`deleted`·`future` 는 **JSON true/false 만** 받는다. 문자열 `"false"`·숫자·null 은 판정을 뒤집으므로 오류다.
- 이 단계가 읽는 키와 한 글자 차이(자리바꿈 포함)인 모르는 키는 처음 본 것만 경고한다(`모르는 키 'conext' — 'context' 오타로 보입니다`).
  같은 이름·id 가 두 번 나와도 처음 한 번만 경고하고 `input.dup_name`·`input.dup_id` 로 센다(예전에는 마지막이 조용히 이겼다).
- 래퍼의 `err` 는 앞 단계가 그 법령을 읽지 못했다는 뜻이다. 그 줄은 처리하지 않고 `경고: 입력 N번째 줄: klaw-xml 이 남긴 err (파일) — 사유` 로 남기고
  `input.err` 로 센다. `run` 은 쓸 수 있는 법령이 0건이면 멈추고, 드라이버가 `--part` 셔드나 전부 못 읽은 코퍼스를 넣는 `all` 은
  경고와 `input.empty: true` 로 드러내고 계속한다(0 이 아닌 종료 코드는 그 코퍼스 전체 빌드 실패다).
- 인자 값 누락(`--out` 으로 끝남), 옵션이 값으로 흡수됨(`--out --no-lean`), 중복 옵션, `--jobs` 의 정수 아님·범위 밖(0=자동, 1..=1024),
  잘못된 `--date`·`--hours-date`(빈 값 또는 실제 달력의 `YYYYMMDD`), 없거나 디렉터리이거나 읽히지 않는 `--files-list` 는 쓰임을 찍고 2 로 끝난다.
  목록 파일의 BOM·빈 줄·`\r` 은 걷어낸다.
- 산출물은 `out` 안 고유 임시 디렉터리(`.klaw-tables-stage.<pid>.<n>`, `create_dir` 로 원자 생성해 기존 파일·링크를 지우거나 따라가지 않음)에 모으고, **모든 단계가 성공한 뒤에만** 내용이 달라진 파일을 `out` 으로 옮기고 이번에 0건이 된 단일 Lean 모듈(`Mirrors.lean`·`Delegs.lean` 등)도 함께 정리한다.
  계산 단계가 실패하면 임시 디렉터리를 지우고 이전 산출물은 그대로 둔다. 교체 단계 자체가 파일별 `rename` 중간에 실패하면 이미 교체된 파일은 되돌아가지 않으므로, 오류에 실패 지점과 이미 교체된 파일 목록을 드러낸다(전체 교체가 원자적이지는 않음). 동일 여부 판정은 통째로 읽지 않고 조각 단위로 비교한다. `--laws` 가 `OUT` 의 산출물, 또는 생성기가 쓰고 지우는
  `lean/KLawC/Brackets`·`lean/KLawC/Equivs` 안의 파일이면(입력을 절삭하므로) 실행 전에 멈춘다.
- `--no-lean` 으로 다시 돌면 지워지지 않고 남는 이전 Lean 모듈 수를 `lean_stale` 과 표준오류 경고로 알린다. 낡은 모듈을 지우지 못하면 종료 코드 2다.
- `probe` 는 여분 인자·여분 칸을 거부하고, 줄 단위 실패(모르는 함수·깨진 JSON·빈 줄·인자 수·타입 오류·분모 0·계산 중 패닉)는
  그 줄만 `"ValueError"` 로 돌려주고 다음 줄로 넘어간다. 표준 입력이 UTF-8 이 아니거나 표준 출력 쓰기·flush 가 실패하면 2 로 끝난다.

### 구간표·금액 표기·코드 (#822)

- **역전·빈 구간은 구간이 아니다.** `100만원 초과 50만원 이하`, `0원 이하` 는 `parse_range` 가 `None` 을 돌려주고 그 행은 `failed` 의 `range` 가 된다.
  상한만 있는 칸(`200만원 이하`)은 하한 0원·`이상` 으로 읽어 `lo_kind` 를 `"이상"` 으로 남긴다(빈 문자열이면 `lo_in` 이 참인 이유가 JSON 에 드러나지 않는다).
- **첫 행 하한과 마지막 행 상한을 본다.** Lean `Table.ok`(`lean/KLawC/Core/Bracket.lean`)는 `first.lo = 0`·`first.loIn`·`last.hi = none` 을 요구한다.
  Rust `check` 가 같은 것을 보지 않아 그런 표에 참이 아닌 `Table.ok … = true` 정리가 나가던 것을 고쳤다: 새 fault `bracketOpen`(A) + `Table.ok … = false` 정리를 낸다.
  중간 행이 파싱 실패로 빠진 부분 표는(빠진 행 탓이므로) 경계를 단정하지 않는다. 계단표(`step`)는 생성 정리가 쌍과 `Row.wf` 만 보므로 경계를 요구하지 않는다.
- **행 하나짜리 표도 버리지 않는다.** 예전에는 `data.len() < 2` 로 표를 통째로 버려 기록조차 없었고, 첫 데이터 행의 구간이 안 읽히면 머리 행으로 접혀 사라졌다.
  이제 그 행은 `failed` 의 `range` 로 남고, 한 행짜리 표는 경계 결함과 함께 남는다.
- 닫히지 않은 `┌`·겹친 상자는 경고와 `tax.box_problems` 로 센다. 표 행의 양끝 `│` 는 하나씩만 걷어내 첫·끝 칸이 빈 행에서 열이 밀리지 않는다.
- **금액 표기의 빈 값·단위 중복·쉼표 위치는 거부한다.** `krw("")`·`",,"`·`십십`(20)·`1천1천`(2,000)·`천백십`(1,110)·`1,0,0만`(100만)·`조억만` 은 모두 `ValueError` 다.
  수 없이 홀로 쓴 단위 하나(`백분의 20` 의 분모 `백`, `만분의 2` 의 `만`)만 1×그 단위로 읽는다. 쉼표는 세 자리마다, 첫 묶음은 1~3자리여야 한다.
- 아주 큰 분수는 `inf` 로 바꾸지 않는다. `float(Fraction)` 이 범위를 넘던 자리는 `None` 이 되어 `fmt` 는 분수 문자열을, `fmt_g`·`probe` 는 `"ValueError"` 를 낸다.
- 법령 dict 에 래퍼 키 `err`·`law` 가 함께 오면 조용히 무시하지 않는다. `err` 는 문자열만 받고(빈 문자열도 `(빈 문자열)` 로 드러냄), `err: 0`·`false` 는 스키마 오류다.
  빈 이름·빈 문자열 `id` 는 멈추고, 삭제된 호·목(`items[].deleted: true`, `subs[].deleted: true`)의 본문은 표·대응 검사에 들어가지 않는다. 음수·중복 코드·번호와 조문 0건 비문맥 법령은
  경고와 `input.code_problems`·`input.empty_law` 로 센다. `input.unknown_keys` 는 서로 다른 오타 키 수가 아니라 **발생 건수**이고, `\u0063ontext` 처럼
  이스케이프된 키도 오타 스캔에 넣는다.
- `--date` 의 연도 0(`00000229`)은 달력에 없으므로 거부한다. `--files-list` 는 경로 앞뒤 공백을 그대로 두고, 정규 파일이 아닌 입력(FIFO·장치)은 받지 않는다(읽다 멈출 수 있다).
- `lean_ident` 는 순수 영숫자 id 만 그대로 쓰고, 그 밖의 글자(`_` 포함)가 있으면 정제한 id 뒤에 64비트 해시를 붙인다(`a-b` 와 `a_b_h…` 가 같은 이름이 되지 않는다).

### 파이썬 쪽에서 부르는 법 (통합용)

`compare.py` 의 `stage_tables_rust(b, laws_jsonl, binary)` 가 `klawc.stage_tables(b)` 와 같은 표준 출력 줄과 같은 `b.mods`
순서(tmods, emods, cmods, mmods)를 낸다. kcap 만 파이썬으로 돌린다. 통합하는 쪽은 이 함수를 `stage_tables` 자리에 옮기고
`laws_jsonl` 을 마련하면 된다. 두 가지 길이 있다.

1. parse 단계가 Rust(`klaw-xml parse`)로 바뀌면 그 JSONL 을 그대로 넘긴다. 세법 표본(아래)에서 `klaw-xml parse` 출력을
   넣은 결과가 파이썬 `b.laws` 를 넣은 결과와 바이트까지 같았다 (`Caps.lean` 은 kcap 몫이라 제외).
2. 파이썬 `b.laws` 를 `json.dumps(l, ensure_ascii=False)` 로 한 줄씩 쓴다. 비용은 54 MB 에 0.39 초
   (법률+행정규칙 전체 약 0.7 GB 면 5 초 안팎)라 여기서 아끼는 시간보다 훨씬 작다.

### 개정 영향 (`[4f amend]`, kamend_impact)

```bash
target/release/klaw-tables amend --laws LAWS.jsonl --out OUT [--no-lean] [--jobs N]
```

- 같은 LAWS.jsonl 을 받는다. 국세(소득세법·법인세법·조세특례제한법·상속세및증여세법·부가가치세법과 그 시행령)와 지방세법·
  지방세특례제한법만 끝까지 읽고(먼저 `name`·`context` 만 본다), 나머지는 버린다. 읽는 칸에 `amendment` 가 더해진다.
- `OUT/amend_impact.jsonl` 을 늘 쓰고, `--no-lean` 이 아니면 `lean/KLawC/AmendImpact.lean` 을 쓴다(내용이 같으면 그대로, 항목이 없어도 씀).
- 표준 출력 한 줄: `{"ais": 항목 수, "ast": {"classifications", "reasons", "laws", "numeric_replacements"}, "amods": [...]}`.
  `ast` 는 파이썬 `kamend_impact.run` 이 돌려주는 stats 와 `json.dumps` 바이트까지 같다(Counter 의 키 순서 포함).
  `ais` 는 목록 대신 수만 준다(항목은 `amend_impact.jsonl` 에 있다). `klawc._tables_rust` 가 이것을 부른다.

## 대조

```bash
python3 compare.py WORK --raw tests/samples/sample_tax      # 디렉터리
python3 compare.py WORK --files LIST.txt [--no-lean]          # 파일 목록
python3 probe.py --n 30000 --seed 2 [--laws WORK/laws.jsonl]  # 함수 단위 (합성 문자열 + 말뭉치 조각)
python3 gen_specs.py | diff - src/specs.rs                    # PAIR_SPECS 가 그대로인지
```

`compare.py` 는 파이프라인 `prepare·parse·resolve` 로 `b.laws` 를 만들어 `WORK/laws.jsonl` 에 쓰고, 파이썬
`klawc.stage_tables` 와 `stage_tables_rust` 를 각각 다른 OUT 에 돌린 뒤 두 OUT 의 모든 파일(jsonl 은 줄마다 값과 바이트,
Lean 은 바이트), 표준 출력, `b.mods` 를 견준다. `probe.py` 는 `klaw-tables probe` 로 함수 하나씩(krw, parse_range,
parse_formula, norm_formula, read_table+check, boxes, lead, extract_numbers, title_key, _context_key, fmt 두 가지,
normalize_form) 견준다. 합성 문자열에는 전각·아랍 숫자, `²`·`①`, U+001C·U+3000·U+00A0·U+2028, `x`·`÷`·`/` 둘레의
단어 글자, 겹치는 금액·비율, 줄바꿈된 표 칸을 섞었다.

| 표본 | 법령 | 대조 건수 | 어긋남 |
|---|---|---|---|
| `tests/samples/` 의 sample, sample_tax, equiv, sample_ext, sample_admrul, sample_checks | 4·5·3·5·1·2 | 13·82·44·14·11·13 | 0 |
| 세법 표본: 법령명에 세법·세특례·지방세·국세·관세가 든 법률·시행령·시행규칙 113개 + 법률 40번째마다 (lean, --no-lean) | 258 | 10205·10181 | 0 |
| 법률 2번째마다 + 행정규칙 10번째마다 | 5254 | 35497 | 0 |
| 법률 5번째마다 | 1128 | 13085 | 0 |
| 행정규칙 100번째마다 | 244 | 806 | 0 |
| 자치법규 50번째마다 / 300번째마다 | 3247 / 542 | 8298 / 1268 | 0 |
| probe 합성 (seed 1·2·3) | | 42000·420000·420000 | 0 |
| probe 말뭉치 조각 (세법·법률5·자치법규) | | 25204·55642·10334 | 0 |

말뭉치는 2026-12-09 스냅샷에서 정렬한 파일 목록의 N번째마다 골랐다(저장소에 넣지 않음). 법률+행정규칙 전체
(30007 파일)는 Rust 만 돌려 멈추거나 오류가 없는지 봤다(파이썬 대조는 메모리 상한 3 GB 를 넘어 하지 않음).

개정 영향은 `compare_amend.py` 로 견준다 (`amend_impact.jsonl` 줄마다 값·바이트, `AmendImpact.lean` 바이트, `len(ais)`, `json.dumps(ast)`, `amods`).

```bash
python3 compare_amend.py WORK --raw ../../tests/samples/amend   # 디렉터리 (--files LIST, --laws LAWS.jsonl 도)
python3 compare_amend.py WORK --synth 2000 --seed 3             # 합성 법령 묶음 (짝수 번째는 lean, 홀수는 --no-lean)
```

| 표본 | 대조 건수 | 어긋남 |
|---|---|---|
| `tests/samples/` 의 amend, sample, sample_tax, equiv, sample_ext, sample_admrul, sample_checks, sample_detc | 7·4·4·4·4·4·4·4 | 0 |
| 말뭉치 세법 일가(국세 5법과 시행령·소득세법 시행규칙·지방세법·지방세특례제한법과 시행령, 15개): 숫자 치환 13건 | 17 | 0 |
| 말뭉치 법률 10번째마다 (564개) | 5 | 0 |
| 말뭉치 법률 2번째마다 + 세법 일가 (2825개) | 17 | 0 |
| 합성 (seed 1·2·3·4, 300·500·2000·2000 묶음) | 1509·3450·13627·13730 | 0 |

통합 확인: `tests/test_rust_pipeline.py` 가 모든 견본(amend 포함, lean·--no-lean)에서 SAME. 말뭉치 법률 30번째마다 +
세법 일가 15개 + 행정규칙 60번째마다(609 파일)를 파이썬 빌드와 `KLAW_RUST=all` 빌드로 돌려 `scripts/compare_build.py` 가
939 파일 SAME(`[4f amend] 숫자 개정 13건: hold 12, no_pair 1`, 두 빌드 115.7 s·1.34 GB / 110.1 s·1.10 GB).

합성 입력은 모든 갈래를 지난다(seed 3: follows 53, stale 34, mismatch_other 33, numeric_value_not_scalar 2296,
national_value_not_unique 3121, local_article_missing 474, local_article_not_unique 456, local_position_missing 71,
local_value_not_unique 89, unparsed missing_context 902·missing_location 1017·unsupported_location_syntax 2057).
같은 조·같은 항·같은 호, 목, 전단·후단, 삭제·신설, 붙은 `같은조`, 곧은·굽은 따옴표, 전각 숫자, 0분의 1, 1.5원,
제목 없음·빈 제목, 지운 조·항, 같은 조코드 둘, 같은 id 를 쓰는 법령(정수 id 포함), 이름 가운데 빈칸, context 법령을 섞었다.

## 맞춘 함정

- 정규식 `\s`·`\d`: 파이썬 표(`gen_tables.py` → `src/pytables.rs`, Python 3.12.3 / Unicode 15.0)로 만든 클래스로 바꿔 넣는다
  (`py::pyre`). U+001C~U+001F 는 공백, `\d` 는 isdecimal. `int()`·`Fraction()` 도 유니코드 10진 숫자 값을 쓴다.
- 뒤보기 `(?<![\d,.])`·`(?<![\d,.원])`, 앞보기 `(?=\d)`·`(?![가-힣])`: regex 크레이트에 없어 손으로 옮겼다(`src/re.rs`).
  regex 의 가장 왼쪽 일치 시작에서 조건을 보고, 어긋나면 다음 글자부터 다시 찾는다. 뒤보기가 모든 갈래 맨 앞에 같은 꼴로
  있고, 앞보기를 쓰는 두 패턴은 시작마다 일치 끝이 하나로 정해져서 파이썬 백트래킹과 같다. `sub` 도 원래 문자열로 판정한다.
- `\b(?:x|÷|/)\b`: 파이썬 단어 글자(isalnum 또는 `_`, `WORD` 표)로 직접 판정한다. `÷`·`/` 는 양쪽이 단어 글자일 때만 맞는다.
- `fullmatch` 는 `\A(?:…)\z`, `^` 는 문자열 처음만.
- 글자 위치: `_role` 의 ±14 글자 창과 단서어 거리, `t[:90]` 은 바이트가 아니라 글자로 센다.
- 파이썬 int 는 크기 제한이 없어 금액·비율·경계값은 `BigInt`, 분수는 `BigRational`(약분, 비교) 이다.
  `int()` 의 4300 자리 한도도 ValueError 로 맞췄다. `Fraction(str)` 은 `\d*(\.\d*)?`(앞에 `\d` 또는 `.\d`) 만 받는다.
- `float(Fraction)` 은 올바른 반올림(2^53 넘으면 큰 수 나눗셈으로 53비트 짝수 반올림), `f"{x:,.2f}"`·`f"{x:g}"` 는
  Rust 포맷(짝수 반올림, 파이썬과 같음을 확인)에 쉼표·지수 꼴을 파이썬처럼 붙였다.
- `str(Fraction)`, `f"{n:,}"`, `None` 을 문자열로 쓰는 메시지(`상한 None원`), `item // 1000`.
- `json.dumps(ensure_ascii=False)`: `", "`·`": "`, 넣은 순서의 키, 제어 문자 `\u00XX`(소문자), 비ASCII 그대로 (`src/json.rs`).
  키 순서는 파이썬 dict 를 만든 순서(`tab.update` 뒤 `faults`, 결함의 `grade` 는 끝, `result` 가 없는 share 항목 등)를 따른다.
- `str.strip()`·`split()`·`strip("│")`·`strip("<> ")`, `"\n"` 로만 나누는 `split("\n")`, 호 텍스트 뒤 빈칸(`units` 의 `it["text"] + " " + …`).
- `unicodedata.normalize("NFKC")` 는 `unicode-normalization` 크레이트. PAIR_SPECS 표 18개의 머리글·lead 에만 쓴다.
- `by = {lname: l}` 는 같은 이름이면 마지막 법령, `numbers` 는 `id` 열쇠라 서로 다른 이름이 같은 id 를 쓰면 다른 법령 숫자를
  쓸 수 있다. 그 경우는 결과를 흉내 내지 않고 오류로 멈춘다(실제 말뭉치에는 없음).
- 집합 순서가 출력에 닿는 곳은 없다(`_candidates` 는 정렬, `used` 는 포함 검사만).
- `write_if_changed` 는 파이썬처럼 보편 줄바꿈으로 읽은 내용과 견준다.

- 개정 영향: `_OP` 의 이름 붙은 갈래, `MONEY.fullmatch`·`RATE.fullmatch` 는 `\A(?:…)\z`(뒤보기는 0 위치라 늘 통과),
  `unparsed` 의 안정 정렬(키 순서가 `laws` 통계에 닿는다), `text.rfind(".", 0, start) + 1`, `re.match(r"같은\s*항")` 은 맨 앞만,
  위치 번호는 BigInt(`art // 1000`, `art % 1000` 은 바닥 나눗셈), `number_rows` 는 같은 id 면 뒤 법령이 이긴다(가려진 법령도
  계산해 ValueError 자리를 맞춤), `_article_text` 는 같은 조코드의 units 글을 모두 잇는다, 국세 이름이 같으면 `laws` 통계는
  처음 자리에 마지막 값.

## 잰 값

`stage_tables` 가 최근 전체 빌드에서 94 초(법률+행정규칙), 131 초(자치법규) 걸렸다. 어디서 쓰는지 cProfile 과 모듈별 시간으로 봤다.

| 표본 (laws.jsonl 크기) | ktax | kequiv | kmirror | kcap | 파이썬 합 | Rust j1 | Rust j2 |
|---|---|---|---|---|---|---|---|
| 법률 1/2 + 행정규칙 1/10 (173 MB, 5254개) | 0.39 s | 0.00 | 12.55 s | 1.44 s | 14.4 s | 1.71 s, 38 MB | 1.17 s, 42 MB |
| 세법 표본 (23 MB, 258개) | 0.10 | 0.00 | 4.44 | 0.86 | 5.4 | 0.31 s, 41 MB | 0.23 s, 44 MB |
| 자치법규 1/50 (34 MB, 3247개) | 0.09 | 0.00 | 2.48 | 0.00 | 2.6 | 0.37 s, 12 MB | 0.26 s, 13 MB |
| 법률+행정규칙 전체 (685 MB, Rust 만) | | | | | (94 s) | 7.8 s, 43 MB | 5.6 s, 46 MB |

- 시간의 대부분(법률 87%, 자치법규 96%)은 kmirror 다. `kmirror.run` 이 `law_numbers` 를 **모든 법령에 두 번** 돈다
  (`scan` 안의 `numbers = {l["id"]: law_numbers(l) for l in by.values()}` 는 짝 검사에 법령 셋만 쓰는데 전부를 계산하고,
  `run` 이 `number_roles.jsonl` 을 위해 다시 계산한다). 법률 표본 cProfile: `extract_numbers` 739,580번 호출에 자체 10.7 s /
  누적 15.7 s(17 s 중), `Counter` 생성 1,479,161번 2.2 s, `finditer` 2,958,320번 1.0 s. 숫자가 없는 단위에서도
  Counter 둘과 정규식 넷을 만든다. Rust 는 법령마다 한 번만 뽑고, 짝 검사용 세 법령만 문맥 표지까지 다시 뽑는다.
- 그다음은 kcap(법률 표본 1.4 s, 세법 표본 0.9 s). cProfile 에서 `re._parser._parse`·`re._compiler._compile` 이 약 1 s 로,
  `caps_for` 가 부를 때마다 패턴 문자열을 새로 만들어 re 캐시에서 밀려나는 것으로 보인다 (klaw-num 쪽에서 볼 일).
- ktax·kequiv 는 1 초 아래다.
- 최대 RSS: Rust 는 법령 256개 창 단위로 흘려 읽어 40 MB 대다. 파이썬은 `b.laws` 를 이미 메모리에 들고 있으므로
  이 단계가 더하는 몫(법률 표본 약 35 MB)보다 `b.laws` 자체(같은 표본 435 MB)가 크다. 통합 뒤 이 단계가 `b.laws` 를
  쓰지 않게 되면(kcap 까지 옮기면) 그만큼 일찍 놓을 수 있다.
- 전체 빌드 추정: 법률+행정규칙 94 s → Rust 약 6~8 s + kcap(파이썬, 약 5~10 s) + JSONL 쓰기(약 5 s, parse 가 Rust 면 0).
  자치법규 131 s → 1/50 표본 비율로 약 15~20 s(Rust).

### 개정 영향 (`[4f amend]`)

| 표본 (laws.jsonl) | 파이썬 `kamend_impact.run` | Rust j1 | Rust j2 |
|---|---|---|---|
| 법률 2번째마다 + 세법 일가 15개 (153 MB, 2825개) | 1.57 s, `b.laws` 위로 +4 MB (`b.laws` 자체 약 320 MB) | 0.46 s, 44 MB | 0.38 s, 44 MB |
| 세법 일가 15개 (10 MB) | 1.54 s | 0.14 s, 26 MB | 0.10 s, 26 MB |

- 파이썬 시간은 거의 모두 세법 일가 몫이다: `_local_articles` 가 인용 차선에서 지방 조문마다 `klawc.units(law)` 를 새로 돌고,
  `number_rows` 가 국세·지방세 법령 전부의 `law_numbers` 를 계산한다. Rust 는 지방 법령의 조문 본문을 한 번 모아 두고,
  나머지 시간은 대부분 JSONL 을 읽는 몫이다(국세·지방세가 아닌 법령은 `name`·`context` 만 본다).

## 아직 안 한 것

- kcap(`[4c cap]`, `caps.jsonl`, `Caps.lean`): klaw-num 이 옮긴다. kcap 은 `ktax.krw`·`ktax.NUMK` 를 쓰므로 Rust 로 옮길 때
  `src/ktax.rs` 의 `krw`·`NUMK`(그리고 `src/re.rs`, `src/py.rs`)를 복사해 같은 의미를 쓰면 된다. 그 전까지 glue 가 파이썬
  `kcap.run(b.laws, b.out, wif)` 를 부른다.
- 조·항·호 번호(`code`, `no`)는 i64 로 읽는다(파이썬은 크기 제한 없음). 넘으면 입력 읽기에서 멈춘다.
- 실제 `klawc.py` 에 붙이는 일(이 크레이트는 Python 파일을 고치지 않는다).
