# klaw-num

ksem 의 수치·과태료 추출 세 모듈을 Rust 로 옮긴 것입니다 (#180).
같은 입력에서 파이썬과 같은 값(키, 키 순서, 형, 원소 순서, `json.dumps(…, ensure_ascii=False)` 바이트)을 냅니다.
결정적 코드만 씁니다. 파이프라인에 LLM 은 없습니다.

## 옮긴 것

| 파이썬 | Rust |
|---|---|
| `ksem/karith.py`: `number`, `tokens`, `parse_expr`, `sane`, `unwrap`, `is_arith`, `box_lines`, `formulas`, `has_table`, `variables`, `phrases`, `show`, `name_of` | `src/karith.rs` |
| `ksem/ksem.py`: `arith_of` (절마다 karith 를 부르는 곳) | `karith::arith_of` |
| `ksem/ktax.py`: `krw`, `_small`, `NUMK` (karith·kcap 이 쓰는 금액 읽기) | `karith::krw` |
| `ksem/kfine.py`: `won`, `amounts`, `law_caps`, `fine_caps`, `table_context`, `table_fine_hits`, `table_fines`, `row_span`, `row_text`, `label`, `_paras_at`, `parent_cites`, `sentence_fines`, `fine_clauses`, `local_fines`, `check_fines` (안의 `art_caps`, `unit_caps`, `fine_codes`, `local_basis`, `fine_articles`, `offense_refs`, `local_records`, `pick`) | `src/kfine.rs` |
| `ksem/kcap.py`: `value`, `caps_for`, `values`, `loc`, `locstr`, `definitions`, `scan`, `fmt`, `emit`(Lean 본문), `run` | `src/kcap.rs` |
| `ksem/klawc.py`: `units`, `lean_doc`, `artlabel`, `write_if_changed` / `ksem/ksemcheck.py`: `level_of` | `src/laws.rs`, `src/kcap.rs` |

`ksem/ktax.py` 의 나머지(누진 구간표)와 `kequiv`, `kmirror` 는 옮기지 않았습니다.
`kfine.LEAN_CONST` 등 상수는 ksemcheck 가 파이썬에서 그대로 씁니다.

## 빌드

```bash
source ~/.cargo/env
cd rust/klaw-num
cargo build --release -j 2      # 공용 서버에서는 메모리 상한(systemd-run ... MemoryMax) 아래에서
cargo test --release -j 2
```

## 쓰기

```bash
target/release/klaw-num fines --laws LAWS.jsonl [--jobs N]
target/release/klaw-num caps  --laws LAWS.jsonl --out OUT [--no-lean] [--jobs N]
target/release/klaw-num call  [--jobs N]  < calls.jsonl
```

- `LAWS.jsonl`: 한 줄에 법령 dict 하나 (`json.dumps(law, ensure_ascii=False)`, `b.laws` 의 순서 그대로, 문맥 전용 법령 포함).
  `klaw-xml parse` 의 출력 꼴 `{"file", "law", "err"}` 도 받습니다(`law` 가 null 인 줄은 건너뜀). 읽는 키:
  법령 `id`(문자열), `name`, `kind`, `context`, `articles`, `annexes`; 조 `code`, `title`, `text`, `deleted`, `paras`, `fine_text`;
  항 `no`, `text`, `deleted`, `items`; 호 `no`, `text`, `subs[].text`; 별표 `kind`, `code`, `title`, `text`.
- `fines`: `kfine.check_fines(laws, ksemcheck.level_of, klawc.units)` 의 레코드를 한 줄씩 표준출력으로(`fines.jsonl` 과 같은 꼴).
  법령 단위로 rayon 병렬, 512개씩 창으로 묶어 입력 순서대로 냅니다.
- `caps`: `kcap.run(laws, OUT, write_if_changed)` 와 같습니다. `OUT/caps.jsonl` 을 쓰고, `--no-lean` 이 아니고 짝이 있으면
  `OUT/lean/KLawC/Caps.lean` 을 내용이 바뀔 때만 씁니다. 표준출력 한 줄:
  `{"pairs": 짝 수, "violations": 한도 위반 수, "why": 짝짓지 못한 사유 집계(Counter 삽입 순서), "mods": ["KLawC.Caps"] 또는 []}`.
- `call`: `{"fn": 이름, "args": [...]}` 한 줄마다 `{"ok": 값}` 또는 `{"err": 문구}`. 빈 줄을 포함해 입력 줄마다 한 줄을 냅니다(#817). 이름과 인자 개수는 `src/calls.rs` 에 있습니다
  (`karith.parse_expr`, `ksem.arith_of`, `kfine.won`, `kcap.caps_for` …). 값의 꼴: 튜플 → 배열, `Fraction` → `[분자, 분모]`,
  `frozenset` → 정렬한 배열. 위치 인자·결과(`amounts`, `table_fine_hits`, `table_context`, `row_text`, `_paras_at`)는 파이썬처럼 글자 단위입니다.
  `err` 는 파이썬이 예외를 내는 경우이고, 문구는 파이썬과 같지 않을 수 있습니다.
- `fines`·`caps` 는 법령이 하나도 없으면(빈 파일이나 전 줄이 건너뛰어짐) 종료 코드 1 입니다(#817). `caps --out` 의 `caps.jsonl`·`lean/KLawC/Caps.lean` 이 `--laws` 입력과 같으면 종료 코드 2 입니다.

### 파이썬 쪽에서 쓰려면

- `stage_norm_checks`: `fines = kfine.check_fines(b.laws, S.level_of, units)` 대신 `b.laws` 를 JSONL 로 쓰고
  `klaw-num fines --laws 그파일 --jobs N` 의 줄을 읽습니다(레코드 dict 의 키 순서까지 같습니다).
- `stage_tables`: `cps, cwhy, cmods = kcap.run(laws, b.out, wif)` 대신 `klaw-num caps --laws 그파일 --out b.out [--no-lean]`.
  `cps` 는 `b.out/caps.jsonl` 의 줄, `cwhy` 는 요약의 `why`, `cmods` 는 `mods` 입니다.
- `ksem.arith_of` 는 문장 파서 안에서 절마다 불리므로 CLI 보다 `ksem-fast-py` 같은 PyO3 묶음에 `karith::arith_of(raw, lexed, arith)`,
  `karith::is_arith(body)` 를 내보내는 편이 맞습니다(아직 묶지 않았습니다).

## 파이썬과 견주기

```bash
python3 rust/klaw-num/compare.py unit                                  # 손으로 고른 사례
python3 rust/klaw-num/compare.py samples                               # tests/samples/* 디렉터리마다
python3 rust/klaw-num/compare.py files --list L [--ctx C] [--tag T]    # XML 목록 (C 는 문맥 전용)
```

`files`·`samples` 는 `klawc.Build` 의 `prepare`·`parse` 단계로 법령을 읽은 뒤 두 가지를 봅니다.

1. 단위 호출: 숫자나 `과태료` 가 든 모든 본문 단위(`klawc.units`)와 별표 본문마다 `ksem.lex_refs` → `ksem.arith_of`,
   `karith.is_arith`·`tokens`·`phrases`·`formulas`, `kfine` 의 문장·표 함수(`table_context`·`row_text` 는 금액마다),
   `kcap.definitions`·`values`·`caps_for`(말뭉치의 따옴표 정의 W 마다)·`value`.
2. 전체 함수: `kfine.check_fines` 레코드마다, `kcap.run` 의 `caps.jsonl` 줄마다, `Caps.lean`, 사유 집계.

값(디코드한 JSON)과 `json.dumps(ensure_ascii=False)` 바이트를 모두 견주고, 첫 차이 자리(JSON 경로)를 보입니다.
양쪽 모두 예외면 일치로 셉니다. 마지막 줄 `cases=N mismatches=M`, 불일치가 있으면 종료 코드 1.

## 맞춘 파이썬 의미 (함정)

- **정규식**: 파이썬 패턴 원문을 그대로 옮겨(`pyre::tr`) fancy-regex 로 돌립니다(뒤보기·앞보기, 파이썬과 같은 왼쪽 우선 역추적).
  - `\s`·`\d` 는 파이썬 판정 표(`klaw-xml` 의 `pytables`)로: U+001C~U+001F 도 공백, `\d` 는 `isdecimal`.
  - MULTILINE 없는 `$` 는 "끝 또는 끝의 줄바꿈 바로 앞"이라 `(?=\n?\z)` 로 옮겼습니다
    (`THRESH_BEFORE` 를 `before[-20:]` 에 걸 때 `before` 가 줄바꿈으로 끝날 수 있습니다).
  - `re.match(s, pos)` 는 `&s[pos..]` 에 `^(?:…)` 를 겁니다(그 패턴들에는 뒤보기가 없습니다). `kcap.definitions` 의
    `LAWREF`·`OTHER` 는 파이썬처럼 잘라 낸 `before` 에 걸어서, 뒤보기가 잘린 앞을 보지 않습니다.
  - `re.split(r"(?=[│├])", box)` 처럼 폭 0 으로 자르는 곳은 손으로 자릅니다. 잡는 그룹이 있는 `re.split`(`karith.SPLIT`)은 구분자를 사이에 끼웁니다.
  - 역추적 상한은 1,000만 단계입니다(#817). 예전에는 상한을 없애(`usize::MAX`) 병적인 입력에서 사실상 끝나지 않았고, 상한을 넘으면 fancy-regex 오류로 멈춥니다.
- **위치**: 파이썬 위치는 글자 단위입니다. 안에서는 바이트로 다루고, `s[max(0, i-20):i]`, `s[i:i+12]`, `s[:200]`, `len(before) - end > 60` 같은
  글자 수 계산은 글자로 셉니다. 밖으로 나가는 위치(`amounts`, `table_fine_hits`)만 글자 위치로 바꿉니다.
- **유리수**: `fractions.Fraction` 을 큰 정수 유리수(`frac.rs`)로 옮겼습니다. `Fraction(str)` 의 문법(부호, `1.`, `.5`, 밑줄, 지수, `a/b`,
  `"."`·`"1.2.3"` 은 ValueError), 유니코드 숫자(`'٣'` 은 3), 기약분수 정규화.
  - `kfine.won` 은 정수가 아닌 금액(`2.5`, `0.4`)을 반올림하지 않고 오류로 돌려줍니다(`krw` 와 같습니다, #817). `int(Fraction)` 은 0 쪽 버림. `ktax.krw` 는 정수가 아니면 ValueError(`karith.number` 는 None 으로 받음).
  - `ktax._small` 은 `str.isdigit()`(`'²'` 도 참)으로 모으고 `Fraction()` 이 거르므로, isdigit 이지만 10진이 아닌 글자는 ValueError 입니다.
- **float**: `kcap.fmt`·`karith.show` 의 `f"{float(q * 100):g}"`. `float(Fraction)` 은 정수 나눗셈의 정확한 반올림(짝수 쪽)이고,
  `:g` 는 유효 6자리를 float 의 정확한 2진 값에서 짝수 쪽으로 반올림합니다(`1234565.0` → `1.23457e+06` 이 아니라 `1.23456e+06`).
  지수는 두 자리 이상(`1e-05`). 둘 다 유리수로 직접 계산합니다.
- **정수**: 금액(`amount`, `cap`, 분자·분모)은 크기 제한 없는 정수입니다(`"9007199254740993"`). 조·항·호 번호는 i64 로 읽고 숫자가 아닌 글자·i64 밖 번호는 조용히 건너뛰지 않고 그 자리를 `INVALID_CODE`(-1)·지정 실패로 표시합니다(#817). 입력 법령의 번호가 i64 밖이면 멈춥니다.
- **`f"{n:,}"`**: 세 자리마다 쉼표(`label`, `kcap.fmt`).
- **순서**: `max(auths, key=…)` 는 같은 값이면 앞의 것(지방자치법이 이김). `sorted(set(…))` 는 정수·문자열(UTF-8 바이트 순 = 코드포인트 순).
  `Counter` 사유 집계는 처음 센 순서. `phrases` 는 나온 자리로 안정 정렬. `level_of` 의 긴 이름 우선은 `sorted(key=len, reverse=True)`
  가 안정 정렬이라 길이가 같으면 표 순서. `formulas` 의 `legend` 는 dict 삽입 순서(다시 넣어도 처음 자리).
- **사전과 집합**: `byname` 은 공백을 지운 이름의 마지막 법령, `kcap` 의 `by_name` 은 원래 이름의 마지막 법령. 집합(`fine_codes`,
  `offense_refs`, `refs`)은 길이·포함만 쓰여 순서가 결과에 나가지 않습니다. `frozenset` 항 집합은 정렬한 목록으로 둡니다.
  `tl not in basis` 는 dict 동등 비교지만 법령ID 가 겹치지 않아(1단계가 중복을 거름) 같은 법령인지와 같습니다.
- **기억(memo)**: `check_fines` 의 `arts`(조의 상한, 항에서 조로 돌아갔는가)는 순수 함수라 스레드마다 따로 둡니다. 법령ID 가 겹치지 않으므로
  파이썬의 전역 기억과 결과가 같습니다.
- **파이썬 예외**: `kcap.values` 의 `'기준의 0분의 1'`(값 None 을 첨자로 씀, TypeError)은 `Err` 로 올려 `caps` 가 실패합니다.
  `kcap.loc` 에 맞지 않는 글, 4300자리를 넘는 숫자의 `int()`, 300겹 넘는 괄호의 RecursionError 는 따라 하지 않았습니다(말뭉치에 없음).
- **`klaw-tables` 와의 겹침**: `ktax.krw`/`NUMK` 는 `rust/klaw-tables`(dev/rust-tables)에도 옮겨져 있습니다. 이 크레이트는 따로 옮긴
  `karith::krw` 를 쓰며, 단위 사례(`karith.krw`·`number`)와 말뭉치 대조에서 파이썬과 같습니다. 합칠 때 한쪽으로 모으면 됩니다.
- **JSON**: `json.dumps(ensure_ascii=False)` 처럼 `\b`·`\f` 는 짧은 이스케이프, 나머지 0x20 미만은 `\u00XX`, 구분자는 `", "`·`": "`.
  (`klaw-xml` 의 `json_str` 은 `\b`·`\f` 를 `\u0008`·`\u000c` 로 씁니다. 말뭉치에 그 글자가 없으면 차이가 드러나지 않습니다.)

## #867 에서 바뀐 것 (후속 경계의 침묵 실패)

이슈 #867 이 지적한 잔류 경계를 고쳤습니다. 재현 시험은 `tests/issue867.rs` 와 모듈 안 시험에 있습니다.

- **위임 한도**: `caps_for`·`caps_named`(정의형·`obj_rx` 경로)가 앞의 하한을 버리지 않고, `lo_rx` 꼬리에 `으로서`·`하는` 을 받습니다. 같은 값에 엄격 경계가 하나라도 있으면(`10을 초과하고 10 미만`) 빈 구간이라 한도가 아닙니다. 한도 이름 뒤 경계에 `인`·`만`·`부터`·닫는따옴표를 넣고, 한도 문구와 대통령령 사이 구간에 숫자가 끼면 다른 한도의 문구를 삼키지 않게 합니다.
- **인용 위치**: `same_rx` 가 `같은 호칭`·`같은 조항`·`같은 항목` 을 위치 참조로 오인하지 않도록 낱말 경계를 봅니다. `법 제5조 및 제6조` 처럼 뒤 조 연쇄를 정의형·assign형 모두 위치로 풀고, `동법 제N조` 도 법 인용으로 읽습니다. `제0조`·`제0항` 은 기본 위치로 접지 않고 `INVALID_CODE` 입니다.
- **assign·호의N·기준 이름**: assign 값의 소수점(`100분의 10.5`)을 받고 단서 사유(`proviso`)를 남기며, 자식 호 목록·`pair_items` 에서 제2호의2 같은 호 갈래를 빠뜨리지 않습니다. 기준 이름 대조는 공백을 보존한 앞말로 `의` 경계 낱말을 확인합니다(`상한기준의` 속 `기준` 거부). 같은 항 안 호 번호 중복은 `dup_items` 에 기록하고 인용 시 `ambiguousCap` 입니다.
- **과태료 상한·금액**: `fine_caps` 가 기준 금액(`매출액 100억원 이하`)을 `thresh_before`/`thresh_after` 로 걷어내고, `이내의 과태료`·`까지의 과태료` 를 읽습니다. `SEG`·`won_checked`·표 단위가 `천억`·`백억`·`십억` 을 읽고, 글머리표 `- 100만원`·범위 `50만원-100만원` 의 하이픈은 음수 부호가 아닙니다(감액 문맥의 `- 100원` 만 음수). `100만원금` 처럼 `원` 뒤에 낱말이 이어지면 금액이 아닙니다.
- **인용 해소·조례**: `「타법」(이하 “법”이라 한다) 제10조` 를 해소하고, 약칭 정의가 있는 글에서 `법 제N조` 는 모법이 아니라 그 타법을 가리킵니다. `과태료 및 수수료는 각각 …` 절을 합쳐 읽고, 조례 폴백에서 근거법 상한이 갈리면 `ambiguous` 입니다.
- **표·회피 과태료**: `(단위: 억원)`·`십억원`·`백억원` 을 읽고, 단위 선언과 표 사이의 빈 줄은 건너뜁니다(표 시작 뒤 빈 줄은 블록 끝). `5배의 과태료`·`5배를 초과하지 아니하는 과태료` 도 `evasion` 레코드입니다.
- **karith**: `1.2.3+4`·`1,2,3+4`·절단된 `⟦E`/`⟧` 는 변수로 승격하지 않고 실패합니다. `만원+1` 은 숫자 10000원이고, `기준 금액의 백분의 20` 은 변수에 공백을 남기며 `100원에 2를 곱한 금액` 의 `100원` 은 숫자입니다. 상자 안의 비`│` 내용 줄은 버리지 않고 `reason: "table"` 입니다.
- **입력·실행**: `Law::from_value` 는 양수가 아닌 조 `code`, 본문 있는 항 `no: 0`, 호 `no: 0` 을 거부하고(klaw-xml 의사 항 `no: 0`·빈 본문·호 있음은 허용, 행정규칙 머리말 빈 호의 예외는 아래 #964 절), 문맥 골격의 잘못된 본문 형을 형 검사 전에 건너뛰지 않습니다. 모든 법령이 `context:true` 이면 `fines`·`caps` 모두 종료 코드 1 이며 기존 산출물을 건드리지 않습니다. `call` 은 UTF-8 이 아닌 줄만 오류로 답하고, `caps` 는 `Caps.lean`·`caps.jsonl` 을 함께 바꾸며 실패 시 되돌립니다. `caps --out` 겹침 검사는 하드링크(같은 inode)도 잡고, 법령 dict 자신의 `err` 키는 래퍼 오류가 아닌 메타데이터로 둡니다. `Frac::to_f64` 는 비정규 구간을 최소 비정규 단위로 반올림합니다.

## #964 에서 바뀐 것 (행정규칙 머리말 빈 호)

행정규칙의 조문을 호로 나눌 때 첫 호 앞 머리말 자리가 `{"no": 0, "text": "", "subs": []}` 호로 들어옵니다. `Law::from_value` 는 첫 자리에서 `no == 0` 이고 `text`·`subs` 가 모두 비고 삭제 표시가 없는 호만 호가 아닌 머리말 자리로 보고 건너뜁니다. 무항 조문의 의사 항에 그 호만 있으면 항 자체도 건너뛰고, 처음부터 비어 들어온 의사 항은 거부합니다. 본문이나 목이 있는 `no < 1000` 호(글이 있는 `no: 0` 포함)와 첫 자리가 아니거나 삭제 표시가 있는 빈 `no: 0` 호는 위 #867 절대로 거부합니다. 재현 시험은 `tests/issue964.rs`, 견본은 `tests/samples/sample_admrul/adm2_empty_header_ho.xml` 입니다.

## #817 에서 바뀐 것 (침묵 실패를 오류·표시로)

이슈 #817 이 지적한 잔류 경계를 고쳤습니다. 재현 시험은 `tests/issue817.rs` 와 모듈 안 시험에 있습니다.

- **위치 인코딩**: 갈래가 0~999 밖이거나 음수·i64 밖 번호면 기본 위치(0)로 접지 않고 `INVALID_CODE`(-1)로 표시하며 짝지우지 않습니다.
  `int_sat` 은 숫자가 아닌 글자·빈 문자열·i64 넘침에 `None` 을 냅니다. `locstr`·`artlabel` 은 음수 코드를 `알 수 없는 위치`로 씁니다.
- **역전 구간**: `이상…이하` 경로(`caps_for`·`caps_named`)와 `item_caps` 도 하한>상한 구간을 한도로 받지 않습니다.
- **금액**: `won_checked`·금액 정규식이 `조` 단위를 읽고, 정수가 아닌 금액은 반올림하지 않고 오류로 돌려줍니다.
  부호와 금액 사이 공백(`- 100원`)도 음수로 보고, 깨진 금액이 한 일치로 뒤의 금액을 삼키지 않게 합니다(`1억2억 3만원` → `3만원`, `amounts`·문장·상한·표 경로 모두).
  표 단위 칸의 쉼표를 검사하고(`1,2,3` 거부), 표 금액은 문서 순서로 내며, 헤더가 열의 성격을 정하면 첫 열 휴리스틱보다 헤더를 먼저 믿습니다.
- **법령 입력**: 문맥 법령이 중간에 끼어도 비문맥 같은 이름 중복을 알립니다. 래퍼의 `err` 는 null 또는 문자열만 받고 빈 문자열도 오류로 건너뜁니다.
  `law: null` 줄은 사유를 남기며, 빈 법령 입력은 `fines`·`caps` 모두 종료 코드 1 입니다. `Law::from_value` 는 없는 `name`·`articles`·`annexes`·빈 `id`·참거짓 `code`를 받지 않고,
  실제 원문에 존재하는 같은 조 코드·항 번호·별표 번호 중복은 패닉하지 않고 표준오류에 경고한 뒤 `kfine`(`ambiguous`·`duplicate-target`·`annex-duplicate-number`)과 `kcap`(`ambiguousCap`·`assign:ambiguousCap`)에 모호성으로 남깁니다. 삭제된 조의 코드는 `codes_sorted` 에 포함하지 않습니다.
- **`fine_text`**: 조 본문이 있어도 `fine_text` 를 함께 쓰고, 삭제된 항의 `fine_text.paras` 본문은 되살리지 않습니다(`Article.deleted_paras`).
- **실행 경계**: `call` 은 함수마다 받는 인자 개수를 확인하고 형 오류(`kfine.local_fines` 제목, `kcap.caps_for` 인자, `level_of` 종류·이름, `exprs` 이유, `karith.show` null)를 오류로 돌려줍니다.
  빈 줄도 한 줄로 답하며, 표준출력의 마지막 flush 실패는 종료 코드 1 입니다. `caps --out` 이 입력 법령 파일과 겹치면 거절합니다.
  정규식 이름 캐시는 각각 1,024개에서 비우고, `Re::count` 는 역추적 오류 항목을 세지 않으며, `definitions` 의 `prev` 는 실패한 정의 뒤에 옛 참조를 버립니다.
- **계산식·값 읽기·짝짓기**: 범례만 있는 상자·빈 상자는 `reason: "noFormula"`, `비고` 와 그 연속 줄은 `reason: "remark"` 로 나옵니다.
  `values` 의 rate_of 경로는 기준 이름이 비면 `baseMismatch` 이고, `scan_dec` 은 모법이 없으면 `noParent`, 조·항에 겹친 같은 한도는 한 번으로 셉니다.
  별표 행이 인용한 상한이 없으면 `para_fallback` 과 `amb_reason: ["row-caps-missing"]` 을 남깁니다. `label(0)` 은 `0원`, 억 단위에도 쉼표를 붙입니다.
  `E::from_j` 는 음수 분모·약분되지 않은 분수·빈 변수 이름을 받지 않고, `Frac::parse` 는 정수부·소수부·분모 자릿수와 지수 값(10만)을 제한합니다.
  `write_if_changed` 는 기존 파일 권한을 유지하고, 디렉터리를 동기화하며, 남은 임시 파일 이름은 다음 번호로 다시 시도합니다.

## #897 에서 바뀐 것 (수치·과태료·구간·한도 잔여 경계)

이슈 #897 이 지적한 잔여 경계를 고쳤습니다. 재현 시험은 `tests/issue897.rs` 에 있습니다.

- **kcap 비율·호별 한도**: `천분의 5`·`백분의 20` 처럼 숫자 없는 분모 표기를 비율로 읽고, `cap_gap` 이 그 문구를 다른 한도로 삼키지 않습니다. 호별 한도는 `부터~까지` 뿐 아니라 `500만원 이하`, `100만원 이상 500만원 이하`, `미만`, 단독 하한(`이상`·`초과`)도 한도로 읽으며, 호의 `다만` 단서는 시행령 쪽 `proviso` 와 같이 사유에 남깁니다(별도 한도로 쪼개지 않고 표시만 합니다). 한 문장에 주어가 둘이면(`기준은 … 정하고, 비율은 …`) 마지막 절의 주어로 뒤쪽 한도를 찾습니다.
- **kfine 과태료 상한**: `N원 미만의 과태료`, `N원을 초과하지 아니하는 과태료`, `N원을 넘지 아니하는 과태료` 상한을 모으고, 기준 금액의 `미만`·`초과하지 아니하는` 은 상한에서 계속 뺍니다. `법 제10조제1항부터 제12조제2항까지` 처럼 범위 끝 조에 항이 붙으면 그 항의 상한을 씁니다(해석할 수 없는 끝 항은 `para_fallback`).
- **karith 말로 된 식**: `기준 금액에 100분의 20을 곱한 금액` 처럼 두 낱말 왼쪽 피연산자의 앞 낱말을 버리지 않고, `100만원과 산출금액 중 적은·큰 금액` 처럼 숫자가 먼저 오는 최대·최소도 읽습니다.
- **법령 입력**: 별표 `kind`(1 별표, 2 별지·서식)와 `code`(N*1000+M, N>=1)를 검사합니다. 삭제된 항 사본 안 호 중복은 `dup_items` 로 세지 않습니다. `fine_text` 는 `all` 이 없거나 비면 멈추고, `paras` 원소는 정확히 `[항, 본문]` 두 개여야 하며, 항 번호 음수·의사 항 없는 0 은 거부하고 중복은 경고합니다. 비문맥 법령의 조문이 하나도 없는 `caps` 입력은 본문이 잘린 입력으로 보고 종료 코드 1 로 멈추며 기존 `Caps.lean` 을 지우지 않습니다.
- **read_laws·Frac·call**: `id` 도 `law` 도 없고 `err: null` 인 법령 dict 를 래퍼로 오인해 건너뛰지 않습니다. `Frac::to_f64` 는 비정규 구간에서 한 번만 반올림하고, `Frac::parse` 의 지수 상한은 앞자리 0 을 뺀 값으로 봅니다. `call` 은 입력이 열려 있어도 이미 읽은 줄의 답을 내보내며(줄의 나머지를 기다리기 전 flush) 스트리밍 호출자가 교착에 빠지지 않습니다.
- **#754 잔여**: `level_of` 는 유니코드 10진 숫자 종류 코드를 정규화해 `C0001`(조례)을 맞히고 이름 앞뒤 공백을 접미사 판정에서 뺍니다. `row_text` 는 여러 줄 칸을 공백으로 잇고, `values` 의 기준 이름 대조는 한 글자 기준명을 긴 이름 끝에서 받지 않습니다. 전역 정규식 캐시 상한은 #817 에서 두었습니다.

## #754 에서 바뀐 것 (침묵 실패를 오류·표시로)

이슈 #754 가 지적한 경계를 고쳤습니다. 재현 시험은 `tests/issue754.rs` 와 모듈 안 시험에 있습니다.

- **법령 입력**: `{"file","law","err"}` 래퍼의 `err` 가 채워진 줄은 법령으로 쓰지 않고 사유를 표준오류에 남깁니다.
  래퍼 판정은 `id` 의 유무로 합니다(법령 dict 의 `file`·`articles` 키로 가르지 않습니다). 같은 `id` 가 두 번 나오면 멈추고,
  같은 이름이 문맥 전용이 아닌 채로 겹치면 표준오류에 알립니다. `articles`·`paras`·`items`·`subs`·`annexes` 가 배열이 아니거나
  `name`·`title`·본문이 문자열이 아니면 빈 값으로 바꾸지 않고 멈춥니다. 숫자 참거짓은 0 만 거짓입니다(`0e10`, `0.0e5`).
- **금액**: 쉼표는 세 자리 묶음 사이에만, 작은 단위는 내림차순 한 번씩만 읽습니다(`1,2,3`·`,만`·`1십2십`·`1억2억` 은 읽지 않음).
  읽지 못한 금액은 세지 않습니다(`won_checked`). 금액 앞의 음수 부호(`-100원`)와 0 상한(`0원 이하의 과태료`)은 상한으로 세지 않습니다.
  형벌 낱말(벌금·징역·금고)이 있는 문장이라고 문장 전체의 과태료 금액을 버리지 않고, 금액에 붙은 형벌만 걸러 냅니다.
  삭제된 항·호·목의 본문은 현행 상한으로 수집하지 않습니다.
- **식 참조**: 실패한 `⟦E0⟧` 참조를 앞말 변수로 대체하지 않고, 식 가운데 박힌 참조도 지우지 않습니다.
  상자 계산식의 범례는 그 식 앞까지의 것만 붙고, 칸이 갈린 상자는 `reason: "table"`, 닫히지 않은 상자는 `reason: "unclosed"` 로 나옵니다.
  `E::from_j` 는 모르는 단위·0 분모·여분·부족한 원소를 받지 않습니다.
- **별표·표**: 별표 상한은 인용 단위마다 따로 두고, 갈리면 `amb_reason: ["annex-caps-differ"]`, 같은 번호의 별표가 둘이면
  `annex-duplicate-number` 를 남깁니다. 본문에서 인용되지 않은 별표도 행이 스스로 근거를 대면 처리합니다.
  `(단위: 만원)` 은 그 선언 뒤 같은 표 블록 안의 금액에만 붙습니다.
- **위치 인코딩**: 조·별표 갈래도 호 갈래와 같이 0~999 로 묶어 `제1조의1000` 이 `제2조` 와 겹치지 않습니다.
  `제0항`·역방향 조 범위는 항·조 지정을 지키지 못한 것으로 표시합니다.
- **실행 경계**: 명령마다 받는 옵션을 고정하고(중복·무관 옵션·값 자리의 다음 옵션·`--jobs` 상한 거부),
  `call` 은 줄마다 실패를 가둡니다. `caps` 는 Lean 을 먼저 쓰고, `--no-lean` 이거나 짝이 없으면 낡은 `Caps.lean` 을 지웁니다.
  `write_if_changed` 는 호출마다 다른 임시 파일을 `create_new` 로 열고 동기화한 뒤 바꾸며, 읽기 실패를 "같음"으로 접지 않습니다.

## 견준 결과 (2026-12-09 스냅샷)

| 묶음 | 법령 | 사례 | 불일치 |
|---|---|---|---|
| `unit` (모듈의 `__main__` 시험, `tests/` 의 kfine 호출, 경계 사례) | - | 475 | 0 |
| `samples` (`tests/samples/*` 7개 디렉터리) | 21 | 686 | 0 |
| S1: `law/body` 20번째마다, `admrul/body` 20번째마다, `ordin/body` 100번째마다 (이름순) | 3,122 | 1,506,865 | 0 |
| S2: S1 법률의 가족(법률·시행령·시행규칙) 615개 + `ordin/body` 100번째마다, 나머지 법률 5,025개는 문맥 전용 | 2,239 + 문맥 5,025 | 2,009,845 | 0 |

S2 에서 `check_fines` 레코드 3,102개, `kcap` 짝 12개와 짝짓지 못한 사유 2,361건(`Caps.lean` 포함)이 모두 같습니다.

**견주지 못한 것**: 파이썬 `kfine.MONEY`(`AMT = SEG(\s*SEG)*` 의 겹친 반복)는 개정 날짜 목록
(`<개정 1994.12.23, 1994.12.31, …>`)에서 지수 역추적에 빠져 끝나지 않습니다. 대조기는 파이썬 호출을 5초에서 끊고 따로 셉니다:
S1 에서 `amounts` 11·`law_caps` 11, S2 에서 `amounts` 17·`law_caps` 18·`table_fine_hits` 1. 같은 본문에서 Rust 는 0.01초 안에 끝납니다
(아래 "지수 역추적"). 파이프라인의 `check_fines` 는 과태료 문장·별표에만 이 정규식을 걸어 지금 표본에서는 걸리지 않았지만,
과태료 조에 긴 개정 목록이 붙으면 파이썬 빌드가 멈출 수 있습니다.

## 잰 값 (S2 의 법령 JSONL 125 MB, 7,264개; 읽기 포함)

| | 파이썬 | Rust jobs 1 | Rust jobs 2 |
|---|---|---|---|
| `check_fines` (`fines`) | 8.2 s, 550 MB (읽기 5.0 s + 실행 2.1 s) | 2.7 s, 189 MB | 2.4 s, 192 MB |
| `kcap.run` (`caps`) | 6.7 s, 546 MB (읽기 4.6 s + 실행 1.1 s) | 2.0 s, 311 MB | 1.7 s, 317 MB |
| 단위 호출 (S2, 200만 건) | 315 s | | 37 s (`call`, JSON 왕복 포함) |

Rust 시간의 대부분(1.3~1.7 s)은 JSONL 읽기입니다.

## 지수 역추적

fancy-regex 는 둘러보기가 있는 패턴을 통째로 역추적하므로 파이썬과 같이 지수 시간이 듭니다. 그래서
`kfine.MONEY`, `_CELL_AMT_END`(`(?<![\d,.])(AMT)…`)는 `pyre::LbRe` 로 돌립니다: 자리마다 한 글자 뒤보기를 손으로 보고,
몸통을 그 자리에 고정해 regex 크레이트(선형, 왼쪽 우선이라 역추적과 같은 그룹)로 맞춥니다. `karith.NUM_TOK` 은 fullmatch 로만
쓰여 끝의 `(?![\d,.])` 가 늘 참이므로 떼어 regex 크레이트로 돌립니다.

`kcap.caps_for` 는 W 마다 패턴을 만듭니다(파이썬은 부를 때마다). Rust 는 W 마다 한 번 만들어 스레드가 함께 쓰고, 큰 유니코드 `\d`
클래스가 든 전체 패턴은 필요 조건(공백을 지운 본문에 W 가 있음, 그리고 `(PHRASE)[^.]{0,40}?DELEG\s*W` 가 맞음)을 통과할 때만 만듭니다.

## 옮기지 않은 것

- `ksem.lex_refs`(괄호·인용 토큰화)는 ksem 문장층에 남습니다. `arith_of` 는 그 결과(`lexed`, `arith`)를 받습니다.
- `ktax`(누진 구간표 `run`), `kequiv`, `kmirror`.
- PyO3 묶음: `arith_of` 를 ksem 안에서 바로 부르려면 필요합니다.
