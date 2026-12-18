# klaw-impact

`klaw.bill_patch.v1` 기반 국회 개정법률안 반사실적 영향도 및 인용 단절 검증 크레이트입니다.

## 주요 모듈
- `apply`: `apply_legislative_patch` (`InsertUnit`, `DeleteUnit` (`Lifecycle::Deleted` 보존), `ReplaceSpan`, `RenumberUnit`, `CrossLawAddendumPatch`, `TransitionalCondition`)
- `impact`: `analyze_impact` (`M4-DANGLING-CITATION`, `M4-ORPHAN-DELEGATION`, `M4-UNRESOLVED-NEW-REF`, `M4-SPAN-MISMATCH`)
