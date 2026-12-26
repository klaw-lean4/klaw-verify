# klaw-impact

시행예정법 가상 스냅샷(`current ⊕ upcoming`, M3) 및 국회 개정법률안 반사실적 패치(`klaw.bill_patch.v1`, M4) 영향도 검증 크레이트입니다.

## 주요 모듈
- `asof`: `project_as_of` (목표 시행일 `as_of` 기준 `current ⊕ upcoming` 결정론적 시점 투영)
- `asof_impact`: `analyze_as_of_impact` / `evaluate_projected_snapshot` (`M3-ORPHAN-CITATION`, `M3-DELEGATION-GAP`, `M3-LIMIT-INVERSION`)
- `apply`: `apply_legislative_patch` (`InsertUnit`, `DeleteUnit` (`Lifecycle::Deleted` 보존), `ReplaceSpan`, `RenumberUnit`, `CrossLawAddendumPatch`, `TransitionalCondition`)
- `impact`: `analyze_impact` (`M4-DANGLING-CITATION`, `M4-ORPHAN-DELEGATION`, `M4-UNRESOLVED-NEW-REF`, `M4-SPAN-MISMATCH`)
