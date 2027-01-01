# klaw-check

3단계 구조 검사(인용·위임·준용 순환·별표·중복 조문·부칙 신호·헌재결정례 `detc_check`·대법원 위임입법 무효 판시 `prec_file`·유권해석↔행정규칙 충돌 `expc_file`)를 수행하는 순수 Rust 크레이트입니다 (`klaw-lean4#180`, `klaw-verify#4`).
구 파이썬 `check`(현재 퇴역)와 동일한 결함 목록(키, 키 순서, 값, 형, 차례) 및 `refs` 상태 갱신 결과를 생성합니다. 결정적 코드만 씁니다. 파이프라인에 파이썬이나 LLM 은 없습니다.

## 옮긴 것 (구 파이썬 대비 매핑 기록)

| 구 파이썬 (퇴역) | Rust (`src/lib.rs`) |
|---|---|
| `art_matches`, `ref_resolves`, `index` | `art_matches`, `Checker::ref_resolves`, `Law.arts`(조 번호 → 사본들, 처음 나온 차례) |
| `check(laws, refs, deleg, junyong, annex, date)` | `Checker::{annex_fault, duplicate_faults, check_ref, deleg_fault, addendum_faults, junyong_faults}` |
| `check` 안의 `_after`, `_art_after`, `plabel` | `after`(법령을 읽을 때 미리 계산), `Checker::art_after`, `junyong_faults` 안 |
| `tarjan` (= `sccs`) | `sccs` |
| `ymd`, `last_amend_date`, `detc_check(dirs, laws, snapshot)` | `ymd`, `last_amend_date`(법령을 읽을 때 조마다 계산), `detc_file` + `glob_xml` |
| `days_in`, `text_signals`, `_SIG_*` 정규식, `_SIG_MSG`, `_CIRC_NO`, `_first_gap`, `signal_faults(laws)` (`#142`) | `src/signals.rs` 의 같은 이름(법령을 읽을 때, 본문을 버리기 전에 법령마다 계산) |

`check` 가 인용 dict 를 고치는 것도 그대로 합니다: `status`(`external`/`ok`/`fault`/`unverifiable`)를 끝에 붙이고,
`alts` 로 다른 법령에서 찾으면 `dst`·`dst_name` 을 제자리에서 바꾸고 `status_note: "ok_ambig"` 를 붙입니다.
기본 대상이 그대로 해소되더라도 생산자가 `amb` 표시(괄호 안 사슬 인용의 모호함 등)를 남겼으면 `status_note: "ok_ambig"` 를 붙여 확실한 인용과 구분합니다(#846). `alts` 는 목록 끝까지 차례로 시도합니다.
준용 목록(`junyong`)의 항목은 `refs` 의 dict 와 **같은 객체**라서 이 변경이 준용 그래프에도 들어갑니다.
그래서 준용은 refs 안의 위치(`--junyong-idx`)로 받습니다. 준용 순환 그래프의 꼭짓점은 `klaw-sem` 전파와 같은
`(법령, 조, 항, 호)` 이고, 자기 자신으로 돌아오는 간선도 순환으로 남깁니다(#846).

문언 신호(`signal_faults`, M: `citeOrder`, `invalidDate`, `repeatedWord`, `paraJump`, `itemJump`)는 `check` 처럼
중복 조문 결함 바로 뒤, 인용 결함 앞에 씁니다. 부칙 신호는 `klaw-xml parse`(문맥 전용 `--ctx` 제외)가 부칙 본문에서 뽑아 둔
`law["add_signals"]`(`[[d, 종류, 내용, 원문 조각], …]` 목록)를 그대로 받아 검사합니다.

## 빌드

```bash
# 워크스페이스 루트(klaw-verify/)에서 빌드 및 시험
cargo build --locked --release -p klaw-check
cargo test --locked -p klaw-check
```

## 쓰기

```bash
target/release/klaw-check check --laws LAWS.jsonl --refs REFS.jsonl --deleg DELEG.jsonl \
    --junyong-idx JIDX.txt --annex ANNEX.jsonl [--date YYYYMMDD] \
    [--detc DIR,DIR --snapshot YYYYMMDD] [--prec DIR,DIR] [--expc DIR,DIR] [--cache-dir CACHE] \
    --faults-out FAULTS.jsonl [--refs-out REFS2.jsonl] [--ok-out OK.jsonl] [--stats-out STATS.json] [--jobs N]
```

입력(모두 한 줄에 dict 하나, 파이썬 `json.dumps(..., ensure_ascii=False)` 로 쓴 것):

- `--laws`: 1단계가 만든 법령 dict(`b.laws`, 문맥 전용 뼈대 포함, 차례 그대로). `klaw-xml parse` 출력
  (`{"file","law","err"}`)도 받습니다. 꼴은 **줄마다** 가립니다(`id` 가 있으면 plain, `law`·`err` 가 있으면 wrapped).
  한 줄에서 가릴 수 없으면(둘 다 있거나 둘 다 없음) `--laws-wrapped`/`--laws-plain` 으로 고정해야 하고, 그렇지 않으면 오류입니다.
- `--refs`, `--deleg`: `resolve(laws)` 가 돌려준 `refs`, `deleg` 차례 그대로.
- `--junyong-idx`: 준용 목록의 각 항목이 `refs` 의 몇 번째 dict 인지 한 줄에 정수 하나(`{id(r): i}` 로 만든다).
  같은 객체가 아닌 준용 dict 를 따로 줄 때는 `--junyong JUNYONG.jsonl`(이때는 `alts` 로 바뀐 `dst` 가 그래프에 들어가지 않는다).
- `--annex`: `annex_refs(laws)`.
- `--date`: `check(..., date=)`. `--detc`·`--snapshot`: `detc_check(dirs, laws, b.eff_date)`. `--prec`: 대법원 판례(`prec`) 위임입법 일탈·무효 판시↔현행 하위법령 교차 검증(`ultraViresInForce` / `ultraViresAmendedAfter`, 두 종류 모두 `detc_check` 와 동일하게 등급 `M`). `--expc`: 법제처(`expc`)·중앙부처(`*CgmExpc`) 유권해석↔현행 행정규칙(`admrul`) 충돌 교차 검증(`expcConflictInForce` / `expcConflictAmendedAfter` / 해석일자 미상 시 `expcConflictDateUnknown`, 모두 `detc_check` 와 동일하게 등급 `M`).

출력:

- `--faults-out`: `stage_check` 가 쓰는 `faults.jsonl` 과 같은 줄들(검사 결함 뒤에 헌재결정례 결함, 그 뒤에 대법원 판례 위임입법 무효 결함, 그 뒤에 유권해석↔행정규칙 충돌 결함).
- `--refs-out`: `check` 가 고친 뒤의 `refs`(뒤 단계 `emit` 등이 `status` 를 본다).
- `--ok-out`: `ok` 목록(= `status == "ok"` 인 refs, 차례 그대로).
- `--stats-out`: `{"laws","refs","refs_external","refs_ok","refs_fault","refs_unverifiable","refs_ambig","junyong",
  "check_faults","detc_seen","detc_faults","detc_unreadable","detc_skipped","prec_seen","prec_faults","prec_unreadable","prec_skipped","expc_seen","expc_faults","expc_unreadable","expc_skipped","junyong_idx_dups","detc_dup_dirs","prec_dup_dirs","expc_dup_dirs","detc_dup_files","prec_dup_files","expc_dup_files",
  "laws_duplicate_ids","laws_duplicate_names","deleg"}`.
  `refs_ok`·`refs_ambig` 은 `status == "ok"` 인 인용과 그중 `status_note: "ok_ambig"` 인 인용 수이고, `refs_fault`·`refs_unverifiable`·
  `refs_external` 은 나머지 상태별 수입니다. `check_faults` 는 `--faults-out` 에 쓴 모든 결함 줄 수(헌재결정례 결함 포함)입니다.
  `deleg` 는 `{"rows","decree","received","unreceived","no_child","child_context","other"}` 로, 대통령령 위임의 수신·미수신·시행령 부재(문맥 전용 포함)·그 밖의 위임 행 수를 나눠 셉니다. 모두 행 수 기준이라 `decree == received + unreceived + no_child` 이고(`child_context` 는 `no_child` 의 부분집합), 중복 위임 행도 `unreceived` 에는 행 수대로 셉니다(결함만 한 건으로 접음). 같은 조·항의 중복 위임 행은 `delegationUnreceived` 결함 한 건으로 접고, 같은 위치·같은 별표를 가리키는 중복 별표 인용도 `danglingAnnex` 한 건으로 접습니다(#846).
  `laws_duplicate_names` 는 같은 정규화 이름으로 실법령이 둘이거나 실법령 없이 문맥 전용만 둘이라 이름 조회를
  나중 법령이 차지하는 이름 수입니다(#24, 입력 순서와 무관한 집합 기준). 문맥 전용 뼈대와 실법령의 동명은
  실법령이 이기는 의도된 겹침이라 세지 않습니다. 이름이 겹치면 표준 오류에도 경고를 남깁니다.
  `detc_seen` 이 `detc_check` 의 두 번째 반환값이고, `detc_unreadable`(읽지 못한 파일)·`detc_skipped`(숨김·대문자 확장자 등)은
  침묵으로 사라지지 않도록 따로 셉니다 (#766). 주문·전문이 하나도 없는 결정례 XML, 판결 내용 섹션(주문·판결요지·판시사항·전문·판례내용)이
  하나도 없는 판례 XML, 회답·이유가 하나도 없는 유권해석 XML 은 읽은 것으로 세지 않고 각각 `detc_unreadable`·`prec_unreadable`·`expc_unreadable` 로 셉니다(#24, INV-03).
  같은 파일을 가리키는 심볼릭 링크·하드 링크가 여럿이면 파일 신원(unix `dev`+`ino`, 그 밖의 플랫폼은 정규 경로)으로 접어 한 번만 읽고,
  접은 링크 수를 `detc_dup_files`·`prec_dup_files`·`expc_dup_files` 로 세며 표준 오류에 경고를 남깁니다(#24). 내용이 같아도
  서로 다른 파일은 접지 않습니다. 같은 종류(`--detc`·`--prec`·`--expc`)의 여러 디렉터리에 걸쳐 같은 신원에 심볼릭 링크 별칭과 정규 파일이 함께 있으면 디렉터리 나열 순서와 무관하게 정규 파일을 대표로 읽고, 같은 신원 후보가 모두 정규 파일(하드 링크)이거나 모두 심볼릭 링크면 `basename`·경로 사전순으로 작은 쪽을 대표로 고릅니다. 그래서 사건·안건 번호 태그가 없는 파일의 `basename` 폴백·출력 순서·캐시 키가 별칭 이름이나 디렉터리 나열 순서에 흔들리지 않습니다.

### 경계 규칙 (#766)

- **출력이 입력을 건드리지 않는다.** `--faults-out`·`--refs-out`·`--ok-out`·`--stats-out` 이 입력(`--laws`·`--refs`·`--deleg`·
  `--annex`·`--junyong-idx`·`--junyong`·`--detc`·`--prec`·`--expc` 디렉터리 안)과 같은 파일이거나 출력끼리 같으면 실행하지 않고 종료 코드 2 로 멈춥니다.
- **실패하면 이전 산출물이 남는다.** 산출물은 같은 디렉터리의 임시 파일에 쓰고, 전부를 만든 뒤 한 번에 rename 합니다. 확정 중
  실패하면 옛 산출물 백업을 되돌리므로 이전 실행의 결함 파일·통계가 새 산출물과 섞이지 않습니다(강제 종료 시 백업이 남을 수 있음).
- **빈 입력은 성공이 아니다.** 법령이 0건이면 오류로 멈춥니다. 필수 입력 `--refs`·`--deleg` 가 0건이어도 인용·위임 검사 전체의 공허 통과라 오류로 멈추고, `--detc`·`--prec`·`--expc` 를 명시했는데 디렉터리별 읽은 건수가 0건(빈 디렉터리·`.xml` 아닌 파일만·전건 읽기 실패 또는 내용 섹션 없음)이어도 오류로 멈춥니다(#24). 준용 인덱스(`--junyong-idx`)와 단독 준용 목록(`--junyong`)은 `refs` 의 부분집합이라 0건이 유효합니다. 없는 `--detc`·`--prec`·`--expc` 디렉터리, 읽지 못한 파일은 오류 또는
  `*_unreadable`·`*_skipped` 로 드러내고, 같은 디렉터리나 부모·자식 디렉터리를 함께 주면 한 번만 봅니다.
  같은 파일을 가리키는 심볼릭 링크·하드 링크가 여럿이어도 한 번만 읽고 `*_dup_files` 로 셉니다(링크만 담긴 디렉터리는
  그 링크가 실제로 유효하게 읽은 파일을 가리킬 때만 0건 오류로 보지 않으며, 읽지 못한 파일·내용 없는 파일로만 접히면
  디렉터리 순서와 무관하게 0건 오류다. 끊긴 링크는 신원이 없어 접지 않고 읽기 실패로 셉니다).
  `.xml` 이름의 FIFO 등 일반 파일이 아닌 항목은 읽지 않고 건너뜁니다. `--detc` 의 빈 항목과 `--detc` 없는 `--snapshot`,
  빈 `--snapshot`, 달력 날짜가 아닌 `--snapshot`/`--date` 는 거부합니다. 모든 입력 줄에서 같은 객체의 중복 키를 거부합니다.
- **인자**: 같은 옵션을 두 번 주거나 `--laws-wrapped` 와 `--laws-plain` 을 함께 주면 거부하고, 옵션 값이 `--` 로 시작하면 값이
  없는 것으로 봅니다(다음 옵션을 먹지 않음). `--jobs` 는 1 이상 1024 이하만 받고, 비UTF-8 인자는 패닉이 아니라 오류(종료 코드 2)입니다.
- **타입**: 참거짓 칸(`context`·`deleted`·`annex_unsure`·`old_version`·`same_law`·`bare`·`explicit`·`proviso`)은 참거짓만,
  번호 칸(`src_art`·`dst_art`·`art`·`para`·`item` 등)은 0 이상 정수만 받습니다(외부 인용 `dst: null` 포함). `src` 및 별표·위임의 `to` 는 문자열,
  법령 `articles` 는 필수입니다. `addendum_date` 목록이나 큰 음수 번호처럼 옮기지 못하는 값은 패닉(101) 대신 명시 오류(2)입니다.
  건너뛰는 행(대통령령 위임이 아닌 위임 행, 하위법령으로 위임된 별표 행)은 `to` 말고 다른 칸을 요구하지 않습니다.
  대통령령이 아닌 위임 행은 검사하지 않는 대신 `stats.deleg.other` 로 셉니다.

메모리: 법령은 한 줄씩 읽어 검사에 쓰는 뼈대(조·항·호·목 번호, 삭제 표시, 시행일, 별표 번호, 부칙에서 뽑은 조 번호)만
남기고 본문은 버립니다. 인용·위임·별표 인용은 8192줄씩 읽어 rayon 으로 처리하고 바로 씁니다. 끝까지 들고 있는 것은
`received`(인용의 (출처, 대상, 조) 모음, 법령 ID 는 정수로 바꿔 둠)와 준용 간선뿐입니다. 결정례는 256개씩 병렬로 읽습니다.

## 환경변수

| 환경변수 | 참조 위치 | 설명 |
|---|---|---|
| `KLAW_CHECK_CACHE_DIR` | `src/main.rs` | `--cache-dir` 미지정 시 사용할 법령 구조 골격(`CachedLaw`), `(CHECK_SRC_HASH, src_law_sha, dst_law_structural_sha)` 간선·별표 진단(`edges`/`annex`), 헌재결정례(`detc`, `KLWCD01`), 대법원 판례(`prec`, `KLWCP01`) 및 유권해석(`expc`, `KLWCX01`) 증인 영속 증분 캐시 디렉터리 |

## 현행 검증

구 파이썬 대조 스크립트(`compare.py`)는 순수 Rust 워크스페이스 전환과 함께 퇴역했습니다. 현행 검증은 Rust 단위·통합 시험 및 [`crates/klaw-g1-gate`](../klaw-g1-gate/README.md) 0-Diff 게이트로 수행합니다.

```bash
cargo test --locked -p klaw-check
cargo test --locked -p klaw-g1-gate
bash scripts/check.sh
```

## 맞춘 파이썬 의미 (함정)

- **준용 순환의 차례**: 준용 간선을 넣은 차례로 돌아 결정적입니다. 꼭짓점은 `(법령, 조, 항, 호)` 로,
  `klaw-sem` 전파의 순환 판정과 같은 단위입니다(#846). 자기 자신으로 돌아오는 간선도 순환으로 보고, 호 단위로만
  다른 호를 거치는 간선은 접지 않습니다. `junyongCycle` 결함에는 대표 꼭짓점의 `law`·`art`·`item` 과 실제 간선을
  따라간 고리(`msg`)가 실립니다.
- **같은 객체**: `junyong` ⊂ `refs`(같은 dict). `alts` 로 바뀐 `dst` 가 준용 그래프에 들어갑니다.
- **dict 차례**: 같은 ID 의 법령이 둘이면 `byid`·`idx`·`have` 는 나중 것, `byname`·`byname_chk` 는 이름이 같은 나중 것.
  중복 조문·부칙 검사는 `idx[l["id"]]`(나중 법령의 조 표)를 봅니다. `idx` 의 조 차례는 처음 나온 차례.
- **기준일 단계**: 파이썬은 앞의 결함(별표, 중복 조문, 인용)을 모은 뒤 한 번에 A→M 으로 내립니다. 결함마다 따로
  정해지므로 만들 때 바로 적용합니다. 부칙·위임·준용 결함은 그 뒤에 만들어지므로 내리지 않습니다(파이썬과 같다).
  붙는 키 차례는 `src_effective, src_art_effective, dst_effective, dst_art_effective`, `grade`·`msg` 는 제자리.
- **`_after`**: `re.sub(r"\D", "", v)` 는 유니코드 10진 글자(예: 아랍 숫자)를 남깁니다. `len(d) == 8` 은 글자 수,
  `d > date` 는 코드포인트 비교(UTF-8 바이트 비교와 같다). 9999 로 시작하면 '모름'.
- **번호**: 조·항·호·목 번호는 파이썬 int 라 크기 제한이 없습니다. i64 를 넘으면 10진 문자열로 들고(`Code`),
  `divmod(code, 1000)` 도 문자열로 합니다. JSON 숫자는 받은 글자 그대로 씁니다(serde_json `arbitrary_precision`).
- **참거짓**: `p.get("deleted")`, `l.get("context")`, `r.get("alts")`, `if para:` 등은 파이썬 참거짓 그대로.
  `r.get("dst_mok", 0)`, `l.get('addendum_date', '')`(None 이면 f-string 이 `None`).
- **`GANADA[mok - 1]`**: 음수 첨자도 파이썬처럼.
- **부칙 문장 나누기**: `re.split(r"(?<=다)\.\s*|시행하고,|시행하며,")` 는 뒤보기라 손으로 나눕니다. 빈 조각도 남깁니다.
- **`sorted(ds)` 의 repr**: `addendumDateClash` 의 `msg` 에 파이썬 `repr(list)` 가 들어갑니다. 시행일 문구
  (`공포 후 …날`)에 `'`·`"`·U+3000 같은 글자가 올 수 있어 `repr(str)` 를 그대로 재현합니다(따옴표 고르기, `\\`·`\n`,
  `str.isprintable()` 이 거짓인 글자는 `\xNN`/`\uNNNN`/`\UNNNNNNNN`, 유니코드 인쇄 가능 판정 표 내장).
- **정규식**: `\s` 는 `str.isspace()`(U+001C~U+001F 포함), `\d` 는 isdecimal — klaw-xml 의 파이썬 표로 클래스를 만듭니다.
  `CITE` 는 뒤보기 `(?<![가-힣])` 가 있어 fancy-regex(되짚기, 파이썬과 같은 왼쪽 우선)로, 나머지는 regex 크레이트로 돌립니다.
  `ymd` 의 `(?<!\d)(\d{8})(?!\d)` 는 "10진 글자 연속이 정확히 8자인 첫 자리"로 손으로 찾습니다.
- **문언 신호 정규식** (`src/signals.rs`): 뒤보기 `(?<!\d)`, `(?<![\d.])`, `(?<![^\s(])`, 앞보기 `(?!\d)`, `(?=\s)`,
  역참조 `\1` 을 뺀 정규식으로 찾고 조건을 손으로 본 뒤, 어긋나면 그 자리 **한 글자 뒤**에서 다시 찾습니다(파이썬
  finditer 가 그 자리에서 실패하고 다음 자리로 가는 것과 같다). 뺀 정규식이 한 자리에서 낼 수 있는 일치가 하나뿐이라
  (기능어들은 첫 글자가 모두 다르고 `\1` 은 공백이 아닌 글자로 시작, 날짜의 `\d{1,2}` 는 뒤가 `.` 이어야 함) 범위도 같습니다.
  `_SIG_SEQ_SKIP_RX` 의 `$` 는 MULTILINE 이 아니라 "끝 또는 끝 줄바꿈 앞"이라 참거짓만 보는 `\n?\z` 로, `\S` 는 파이썬
  공백표의 여집합으로 씁니다. `text[max(0, s-30):e+30]`, `text[max(0, s-12):s]` 는 글자 단위.
  같은 어절 찾기에서 파이썬은 인용 자리를 `"Q"*len`, 표 줄(│ ┃)을 `" "*len` 으로 바꿔 **글자 수**를 지킵니다. 여기서는
  **바이트 수**까지 지키도록 같은 UTF-8 길이의 대체 글자(인용: Q/Ω/丂/𐀀, 표 줄: 공백/U+00A0/U+3000, 4바이트는 U+00A0 둘)를
  넣어 찾은 위치를 그대로 원문에 씁니다. 찾기에는 공백인지, `(` 인지, 기능어 글자인지만 쓰이므로 결과가 같습니다.
  `int()` 는 유니코드 10진 글자도 읽습니다(`20٢٣년`). 항·호 번호 건너뜀의 `n // 1000`, `n % 1000` 은 큰 수도 문자열로.
- **json.dumps**: 구분자 `", "`·`": "`, `\b`·`\f` 는 짧은 꼴, 나머지 제어 문자는 `\u00XX`, 비ASCII 는 그대로.
- **detc_check**: lxml `root.iter()` 의 요소마다 `.text`(첫 자식 노드 앞의 글, 주석이 첫 자식이면 없음)를
  `strip()` 해서 태그별로 `"\n"` 과 함께 잇습니다. 이름공간이 있는 태그는 `{ns}이름` 이라 어떤 필드와도 같지 않습니다.
  파일 목록은 `sorted(glob(d/**/*.xml, recursive=True))`: 점으로 시작하는 파일·폴더는 건너뛰고 경로 문자열로 정렬.
  없는 디렉터리와 읽지 못한 하위 디렉터리는 오류로 멈추고, 심볼릭 링크 디렉터리는 따라가지 않습니다(깊이 상한 64).
  읽지 못한 파일(XML 오류·비UTF-8)과 숨김·대문자 확장자 항목은 `detc_unreadable`·`detc_skipped` 로 셉니다 (#766).

## 역사적 포팅 동치 대조 기록 (2026-12-09 · 2026-12-12 스냅샷)

> 아래 표와 수치는 구 파이썬 구조 검사기를 Rust `klaw-check` 로 이관할 당시(2026-12-09 · 2026-12-12 스냅샷) 퇴역한 대조 하네스로 측정한 역사적 기준 기록입니다.

모두 `mismatches=0` 입니다. cases = 결함 줄 + 고친 refs 줄 + ok 줄. 시간·RSS 는 같은 JSONL 을 읽어
`check`(+`detc_check`)만 돌린 프로세스의 `/usr/bin/time` 값입니다(파이썬은 JSONL 읽기 포함, Rust 도 같다).

| 입력 | 기준일 | cases | 파이썬 | Rust jobs 1 | Rust jobs 2 |
|---|---|---|---|---|---|
| `tests/samples/*` 6개 폴더 각각, 그리고 합쳐서 + `sample_detc` | 없음 / 20261209 / 20200101 | 10+23+16 (합친 것) | 0.1 s, 27 MB | 0.00 s, 6 MB | 0.01 s, 6 MB |
| 합성 300개 (결정례 XML 포함) | 없음 / 20261209 | 23374 | | | |
| law 이름순 2번째마다 2820개, `--part 0/4`(나머지 2084개는 문맥 뼈대) + detc 38760개 전부 | 없음 | 799+88247+78499 | 923 s, 472 MB | 24.7 s, 99 MB | 4.9 s, 106 MB |
| 같은 입력, detc 없이 | 20261209 | 799+88247+78499 | 5.8 s, 470 MB | 2.7 s, 91 MB | 1.9 s, 92 MB |
| law 5640 + admrul 24367 전부, `--part 0/8` (법령 29512, 인용 157332, 준용 4957) | 20261209 | 2293+157332+154332 | 21.2 s, 1485 MB | 6.1 s, 373 MB | 2.9 s, 374 MB |
| 같은 입력 | 없음 | 2293+157332+154332 | 14.4 s, 1485 MB | 3.8 s, 373 MB | 2.7 s, 374 MB |

문언 신호(#142)를 옮긴 뒤 다시 견준 값 (develop 병합 뒤, 2026-12-12):

| 입력 | 기준일 | cases | 파이썬 | Rust jobs 1 | Rust jobs 2 | 신호 결함 |
|---|---|---|---|---|---|---|
| `tests/samples/*` 합쳐서 | 없음 | 17+27+18 | 0.10 s, 28 MB | 0.00 s, 6 MB | 0.01 s, 7 MB | citeOrder 1, invalidDate 1, paraJump 3, repeatedWord 1 |
| 합성 300개 | 없음 / 20261209 | 44218 | | | | citeOrder 4181, invalidDate 7073, repeatedWord 6741, paraJump 1383, itemJump 1445 |
| law + admrul 전부, `--part 0/8` | 없음 | 2546+157356+154436 | 22.1 s, 1486 MB | 5.3 s, 375 MB | | citeOrder 14, invalidDate 1, repeatedWord 2, paraJump 152, itemJump 82 |
| 같은 입력 | 20261209 | 2546+157356+154436 | 24.1 s, 1486 MB | 5.4 s, 375 MB | 3.8 s, 377 MB | 같음 |
| law 이름순 2번째마다 2820개, `--part 0/4` + detc 39148개 전부 | 없음 | 814+88247+78499 | 13.7 s, 472 MB | 8.1 s, 99 MB | 4.6 s, 107 MB | citeOrder 9, invalidDate 2, paraJump 3, itemJump 1 |

합성 입력은 신호마다 경계를 밟는 조각(`SIG_FRAGS`)을 조문·항·호·목 본문에 섞고, 법령 절반에 `klawc.text_signals` 로 만든
`add_signals`(날짜 문자열 셋)를 붙입니다: 건너뛰는 앞말(`별표 2 가목…`, `…법령제120호…`), 뒤보기 경계(`12023년…`, `1.2023. 4. 31.`),
앞보기 경계(`2023. 4. 31.1`), 유니코드 숫자(`20٢٣년`, 전각 `２`), 자리 표시자(`00일`, `0.`), 같은 어절의 앞 글자(`갑및 및`, `(그 그`,
파이썬만의 공백 `\x1c`), 인용 가리기(`「및 및」`, `“이 이” 이 이`), 표 줄(`│`, `┃`, 4바이트 글자가 든 표 줄), 항 번호 ①
보정, 호 번호 0·가지 호.

- 코퍼스 표본의 결함 종류: danglingArticle/Para/Item/Mok, deletedArticle/Para, danglingAnnex, duplicateArticle,
  addendumDangling, delegationUnreceived, junyongCycle(1건, 모음으로 견줌), 기준일로 내린 M.
- 실제 결정례 38760개는 이 표본에서 결함을 하나도 내지 않습니다(양쪽 같음): 주문 대부분이 「법령명」 없이 조를 부르므로
  `CITE` 의 `law` 무리가 비어 대상 법령을 정하지 못합니다. 그래서 결정례 경로는 합성 입력(주문·결정요지·전문의 "주 문",
  종국일자/선고일자 꼴, 시한, 개정 표지, 이름공간, 첫 자식이 주석, 깨진 XML, 숨은 파일, 하위 폴더, 아랍 숫자 조 번호)으로 봤습니다.
- 파이썬 결정례 대조가 느린 것(923 s)은 거의 모두 `detc_check` 입니다. Rust 는 파일을 256개씩 병렬로 읽습니다.
- `copySplit` 은 합성 입력에서도 나오지 않았습니다(사본 하나가 맞지 않는데 합친 조건은 맞는 경우가 거의 생기지 않는다). 코드는 옮겼습니다.

## 역할 경계 및 참고 (v2 순수 Rust)

- `stage_check` 의 `summary.json` 집필과 빌드 로그 출력은 `klaw-lean4` 의 `klaw-build` 가 `--stats-out` 과 결함 줄을 받아 처리합니다.
- 결정례 XML 은 `roxmltree` 로 엄격히 읽으며, UTF-8 이 아닌 결정례 파일은 침묵 건너뜀 없이 `detc_unreadable` 로 계수합니다(`#766`).
- 잘못된 입력 타입이나 스키마 위반은 종료 코드 `2` 로 명시 거부합니다.
