use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use klaw_spec::{
    AstUnit, CitationEdge, DelegationEdge, FindingGrade, FindingRecord, LegislativePatch,
    Lifecycle, UnitCoord,
};
use regex::Regex;
use serde::{Deserialize, Serialize};

pub use crate::apply::RULE_SPAN_MISMATCH;
use crate::apply::{apply_legislative_patch, PatchApplyError, PatchedCorpus};
use crate::{format_coord, make_finding, sort_findings, OrdUnitCoord};

/// Rule ID emitted when a live citation edge points to a deleted or renumbered target
/// without an accompanying `CrossLawAddendumPatch` updating the caller.
pub const RULE_DANGLING_CITATION: &str = "M4-DANGLING-CITATION";

/// Rule ID emitted when a delegation's enabling unit is deleted or loses its delegation
/// phrase without transitional coverage.
pub const RULE_ORPHAN_DELEGATION: &str = "M4-ORPHAN-DELEGATION";

/// Rule ID emitted when newly inserted or replaced bill text references a coordinate
/// that does not exist or is `Lifecycle::Deleted` in the post-patch corpus.
pub const RULE_UNRESOLVED_NEW_REF: &str = "M4-UNRESOLVED-NEW-REF";

const DELEGATION_PHRASES: &[&str] = &[
    "대통령령으로 정한다",
    "총리령으로 정한다",
    "부령으로 정한다",
    "조례로 정한다",
    "규칙으로 정한다",
    "대통령령이 정하는",
    "총리령이 정하는",
    "부령이 정하는",
];

fn article_ref_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"제(\d+)조(?:의(\d+))?(?:\s*제(\d+)항)?")
            .expect("article reference regex must compile")
    })
}

/// Counterfactual impact report comparing baseline and post-patch findings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactReport {
    /// Blast-radius slice of coordinates touched by the patch.
    pub dirty_coords: BTreeSet<OrdUnitCoord>,
    /// Findings present in the baseline corpus prior to applying the patch.
    pub baseline_findings: Vec<FindingRecord>,
    /// Findings present in the post-patch corpus (including patch diagnostics).
    pub post_patch_findings: Vec<FindingRecord>,
    /// Findings newly introduced by the patch (`post_patch_findings \ baseline_findings`).
    pub newly_introduced: Vec<FindingRecord>,
    /// Baseline findings resolved by the patch (`baseline_findings \ post_patch_findings`).
    pub resolved: Vec<FindingRecord>,
}

/// Analyzes the counterfactual impact of applying `patch` to `baseline` given
/// `citations` and `delegations`.
pub fn analyze_impact(
    baseline: &[AstUnit],
    citations: &[CitationEdge],
    delegations: &[DelegationEdge],
    patch: &LegislativePatch,
) -> Result<ImpactReport, PatchApplyError> {
    let baseline_map = build_unit_map(baseline);
    let empty_set: BTreeSet<OrdUnitCoord> = BTreeSet::new();

    let mut baseline_findings = Vec::new();
    evaluate_citations(&baseline_map, citations, &empty_set, &mut baseline_findings);
    evaluate_delegations(
        &baseline_map,
        delegations,
        &empty_set,
        &mut baseline_findings,
    );
    sort_findings(&mut baseline_findings);

    let patched: PatchedCorpus = apply_legislative_patch(baseline, patch)?;
    let post_map = build_unit_map(&patched.units);

    let mut post_patch_findings = patched.diagnostics.clone();
    evaluate_citations(
        &post_map,
        citations,
        &patched.cross_law_patched_coords,
        &mut post_patch_findings,
    );
    evaluate_delegations(
        &post_map,
        delegations,
        &patched.transitional_covered_coords,
        &mut post_patch_findings,
    );
    evaluate_unresolved_new_refs(
        &post_map,
        &patched.inserted_or_replaced_coords,
        &mut post_patch_findings,
    );
    sort_findings(&mut post_patch_findings);

    let baseline_ids: BTreeSet<&str> = baseline_findings.iter().map(|f| f.id.0.as_str()).collect();
    let post_ids: BTreeSet<&str> = post_patch_findings
        .iter()
        .map(|f| f.id.0.as_str())
        .collect();

    let mut newly_introduced: Vec<FindingRecord> = post_patch_findings
        .iter()
        .filter(|f| !baseline_ids.contains(f.id.0.as_str()))
        .cloned()
        .collect();
    sort_findings(&mut newly_introduced);

    let mut resolved: Vec<FindingRecord> = baseline_findings
        .iter()
        .filter(|f| !post_ids.contains(f.id.0.as_str()))
        .cloned()
        .collect();
    sort_findings(&mut resolved);

    Ok(ImpactReport {
        dirty_coords: patched.dirty_coords,
        baseline_findings,
        post_patch_findings,
        newly_introduced,
        resolved,
    })
}

fn build_unit_map(units: &[AstUnit]) -> BTreeMap<OrdUnitCoord, &AstUnit> {
    let mut map = BTreeMap::new();
    for unit in units {
        map.insert(OrdUnitCoord(unit.coord.clone()), unit);
    }
    map
}

fn is_live(map: &BTreeMap<OrdUnitCoord, &AstUnit>, coord: &UnitCoord) -> bool {
    map.get(&OrdUnitCoord(coord.clone()))
        .map(|u| u.envelope.lifecycle == Lifecycle::Live)
        .unwrap_or(false)
}

fn evaluate_citations(
    unit_map: &BTreeMap<OrdUnitCoord, &AstUnit>,
    citations: &[CitationEdge],
    cross_law_patched_coords: &BTreeSet<OrdUnitCoord>,
    out: &mut Vec<FindingRecord>,
) {
    for edge in citations {
        // Only live callers can produce dangling citations.
        if !is_live(unit_map, &edge.from) {
            continue;
        }
        // If the caller was explicitly updated via CrossLawAddendumPatch, the old edge is superseded.
        if cross_law_patched_coords.contains(&OrdUnitCoord(edge.from.clone())) {
            continue;
        }
        let Some(target) = &edge.to else {
            continue;
        };
        if !is_live(unit_map, target) {
            let status = match unit_map.get(&OrdUnitCoord(target.clone())) {
                Some(u) if u.envelope.lifecycle == Lifecycle::Deleted => "deleted/renumbered",
                Some(_) => "non-live",
                None => "missing",
            };
            let finding = make_finding(
                RULE_DANGLING_CITATION,
                FindingGrade::A,
                edge.from.clone(),
                vec![target.clone()],
                format!(
                    "Live citation from {} ({}) targets {} unit {}",
                    format_coord(&edge.from),
                    edge.raw_ref,
                    status,
                    format_coord(target)
                ),
            );
            out.push(finding);
        }
    }
}

fn has_delegation_phrase(text: &str, raw_phrase: &str) -> bool {
    if !raw_phrase.is_empty() && text.contains(raw_phrase) {
        return true;
    }
    DELEGATION_PHRASES.iter().any(|p| text.contains(p))
}

fn evaluate_delegations(
    unit_map: &BTreeMap<OrdUnitCoord, &AstUnit>,
    delegations: &[DelegationEdge],
    transitional_covered_coords: &BTreeSet<OrdUnitCoord>,
    out: &mut Vec<FindingRecord>,
) {
    for edge in delegations {
        if transitional_covered_coords.contains(&OrdUnitCoord(edge.from.clone())) {
            continue;
        }
        let reason = match unit_map.get(&OrdUnitCoord(edge.from.clone())) {
            None => Some("enabling unit is missing"),
            Some(unit) if unit.envelope.lifecycle != Lifecycle::Live => {
                Some("enabling unit is deleted or non-live")
            }
            Some(unit) if !has_delegation_phrase(&unit.text, &edge.raw_phrase) => {
                Some("enabling unit lost its delegation phrase")
            }
            Some(_) => None,
        };

        if let Some(reason) = reason {
            let related = edge.to.iter().cloned().collect();
            let finding = make_finding(
                RULE_ORPHAN_DELEGATION,
                FindingGrade::M,
                edge.from.clone(),
                related,
                format!(
                    "Orphan delegation from {} ({:?}, {}): {}",
                    format_coord(&edge.from),
                    edge.to_kind,
                    edge.raw_phrase,
                    reason
                ),
            );
            out.push(finding);
        }
    }
}

fn evaluate_unresolved_new_refs(
    unit_map: &BTreeMap<OrdUnitCoord, &AstUnit>,
    inserted_or_replaced_coords: &BTreeSet<OrdUnitCoord>,
    out: &mut Vec<FindingRecord>,
) {
    let re = article_ref_regex();

    for key in inserted_or_replaced_coords {
        let Some(unit) = unit_map.get(key) else {
            continue;
        };
        if unit.envelope.lifecycle != Lifecycle::Live {
            continue;
        }
        let doc = &unit.coord.0;

        for caps in re.captures_iter(&unit.text) {
            let art_num = &caps[1];
            let art_code = match caps.get(2) {
                Some(sub) => format!("제{art_num}조의{}", sub.as_str()),
                None => format!("제{art_num}조"),
            };
            let para_no = caps.get(3).and_then(|m| m.as_str().parse::<u32>().ok());
            let ref_coord = UnitCoord(doc.clone(), art_code.clone(), para_no, None, None);

            // Check if exact coordinate is live, or (for paragraph refs) parent article is live,
            // or (for article refs) any live unit with the same doc & art_code exists.
            let resolved = if let Some(p) = para_no {
                is_live(unit_map, &ref_coord)
                    || is_live(
                        unit_map,
                        &UnitCoord(doc.clone(), art_code.clone(), None, None, None),
                    )
                    || unit_map.values().any(|u| {
                        u.envelope.lifecycle == Lifecycle::Live
                            && &u.coord.0 == doc
                            && u.coord.1 == art_code
                            && u.coord.2 == Some(p)
                    })
            } else {
                unit_map.values().any(|u| {
                    u.envelope.lifecycle == Lifecycle::Live
                        && &u.coord.0 == doc
                        && u.coord.1 == art_code
                })
            };

            if !resolved {
                let raw_match = caps.get(0).map(|m| m.as_str()).unwrap_or("");
                let finding = make_finding(
                    RULE_UNRESOLVED_NEW_REF,
                    FindingGrade::A,
                    unit.coord.clone(),
                    vec![ref_coord],
                    format!(
                        "Newly inserted/replaced text in {} references unresolved or deleted unit {}",
                        format_coord(&unit.coord),
                        raw_match
                    ),
                );
                out.push(finding);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use klaw_spec::{
        AmbiguityKind, CalendarDate, CorpusKind, DelegationTargetKind, DocRole, DocUid,
        PartialAmendOp, RecordId, ScopeEnvelope, ValidWindow,
    };

    fn doc(raw_id: &str) -> DocUid {
        DocUid {
            corpus: CorpusKind::Law,
            raw_id: raw_id.to_string(),
            mst: format!("MST-{raw_id}"),
            eff_date: CalendarDate::parse("2025-01-01").unwrap(),
        }
    }

    fn coord(raw_id: &str, art: &str) -> UnitCoord {
        UnitCoord(doc(raw_id), art.to_string(), None, None, None)
    }

    fn live_unit(raw_id: &str, art: &str, text: &str) -> AstUnit {
        AstUnit {
            coord: coord(raw_id, art),
            heading: Some(art.to_string()),
            text: text.to_string(),
            envelope: ScopeEnvelope {
                lifecycle: Lifecycle::Live,
                doc_role: DocRole::PrimaryNorm,
                hierarchy_level: 1,
                norm_semantic_enabled: true,
                is_context_skeleton: false,
                valid_window: ValidWindow {
                    from: CalendarDate::parse("2025-01-01").unwrap(),
                    to: None,
                },
            },
        }
    }

    fn citation(from: UnitCoord, to: UnitCoord, raw_ref: &str) -> CitationEdge {
        CitationEdge {
            id: RecordId::from_bytes(format!("{from:?}->{to:?}:{raw_ref}").as_bytes()),
            from,
            to: Some(to),
            raw_ref: raw_ref.to_string(),
            ambiguity: AmbiguityKind::Unambiguous,
        }
    }

    fn delegation(from: UnitCoord, to: Option<UnitCoord>, raw_phrase: &str) -> DelegationEdge {
        DelegationEdge {
            id: RecordId::from_bytes(format!("{from:?}->{to:?}:{raw_phrase}").as_bytes()),
            from,
            to,
            to_kind: DelegationTargetKind::PresidentialDecree,
            raw_phrase: raw_phrase.to_string(),
        }
    }

    fn eff_date() -> CalendarDate {
        CalendarDate::parse("2026-07-01").unwrap()
    }

    #[test]
    fn positive_control_dangling_citation_on_delete_without_addendum() {
        let baseline = vec![
            live_unit("LAW-A", "제10조", "제10조 본문 내용이다."),
            live_unit("LAW-B", "제15조", "LAW-A 제10조를 준용한다."),
        ];
        let citations = vec![citation(
            coord("LAW-B", "제15조"),
            coord("LAW-A", "제10조"),
            "제10조",
        )];
        let patch = LegislativePatch::PartialAmendOp {
            doc: doc("LAW-A"),
            effective_date: eff_date(),
            operations: vec![PartialAmendOp::DeleteUnit {
                target: coord("LAW-A", "제10조"),
            }],
        };

        let report = analyze_impact(&baseline, &citations, &[], &patch).unwrap();
        assert!(report.baseline_findings.is_empty());
        assert_eq!(report.newly_introduced.len(), 1);
        let f = &report.newly_introduced[0];
        assert_eq!(f.rule_id, RULE_DANGLING_CITATION);
        assert_eq!(f.grade, FindingGrade::A);
        assert_eq!(f.primary_coord, coord("LAW-B", "제15조"));
        assert_eq!(f.related_coords, vec![coord("LAW-A", "제10조")]);
    }

    #[test]
    fn negative_control_no_dangling_citation_with_cross_law_addendum() {
        let baseline = vec![
            live_unit("LAW-A", "제10조", "제10조 본문 내용이다."),
            live_unit("LAW-A", "제11조", "제11조 본문 내용이다."),
            live_unit("LAW-B", "제15조", "제10조를 준용한다."),
        ];
        let citations = vec![citation(
            coord("LAW-B", "제15조"),
            coord("LAW-A", "제10조"),
            "제10조",
        )];
        let patch = LegislativePatch::PartialAmendOp {
            doc: doc("LAW-A"),
            effective_date: eff_date(),
            operations: vec![
                PartialAmendOp::DeleteUnit {
                    target: coord("LAW-A", "제10조"),
                },
                PartialAmendOp::CrossLawAddendumPatch {
                    target_doc: doc("LAW-B"),
                    ops: vec![PartialAmendOp::ReplaceSpan {
                        target: coord("LAW-B", "제15조"),
                        old_span: "제10조를 준용한다.".to_string(),
                        new_span: "관련 규정을 준용한다.".to_string(),
                    }],
                },
            ],
        };

        let report = analyze_impact(&baseline, &citations, &[], &patch).unwrap();
        assert!(
            report
                .post_patch_findings
                .iter()
                .all(|f| f.rule_id != RULE_DANGLING_CITATION),
            "expected 0 M4-DANGLING-CITATION, got: {:?}",
            report.post_patch_findings
        );
    }

    #[test]
    fn positive_and_negative_control_orphan_delegation() {
        let baseline = vec![live_unit(
            "LAW-A",
            "제20조",
            "필요한 사항은 대통령령으로 정한다.",
        )];
        let delegations = vec![delegation(
            coord("LAW-A", "제20조"),
            Some(coord("DECREE-A", "제5조")),
            "대통령령으로 정한다",
        )];

        // Positive control: deleting enabling unit without transitional coverage -> M4-ORPHAN-DELEGATION (Grade M).
        let patch_orphan = LegislativePatch::PartialAmendOp {
            doc: doc("LAW-A"),
            effective_date: eff_date(),
            operations: vec![PartialAmendOp::DeleteUnit {
                target: coord("LAW-A", "제20조"),
            }],
        };
        let report_pos = analyze_impact(&baseline, &[], &delegations, &patch_orphan).unwrap();
        assert_eq!(report_pos.newly_introduced.len(), 1);
        assert_eq!(
            report_pos.newly_introduced[0].rule_id,
            RULE_ORPHAN_DELEGATION
        );
        assert_eq!(report_pos.newly_introduced[0].grade, FindingGrade::M);

        // Negative control: deleting enabling unit WITH TransitionalCondition -> 0 M4-ORPHAN-DELEGATION.
        let patch_covered = LegislativePatch::PartialAmendOp {
            doc: doc("LAW-A"),
            effective_date: eff_date(),
            operations: vec![
                PartialAmendOp::DeleteUnit {
                    target: coord("LAW-A", "제20조"),
                },
                PartialAmendOp::TransitionalCondition {
                    target: coord("LAW-A", "제20조"),
                    condition_text: "종전의 대통령령은 이 법 시행 후 6개월간 효력을 가진다."
                        .to_string(),
                    effective_from: Some(eff_date()),
                },
            ],
        };
        let report_neg = analyze_impact(&baseline, &[], &delegations, &patch_covered).unwrap();
        assert!(report_neg.newly_introduced.is_empty());
    }

    #[test]
    fn positive_and_negative_control_unresolved_new_ref() {
        let baseline = vec![
            live_unit("LAW-A", "제1조", "목적 조항이다."),
            live_unit("LAW-A", "제10조", "삭제될 조항이다."),
        ];

        // Positive control: newly inserted unit references deleted 제10조 -> M4-UNRESOLVED-NEW-REF (Grade A).
        let patch_unresolved = LegislativePatch::PartialAmendOp {
            doc: doc("LAW-A"),
            effective_date: eff_date(),
            operations: vec![
                PartialAmendOp::DeleteUnit {
                    target: coord("LAW-A", "제10조"),
                },
                PartialAmendOp::InsertUnit {
                    target: coord("LAW-A", "제12조"),
                    text: "제10조에 따라 신고하여야 한다.".to_string(),
                },
            ],
        };
        let report_pos = analyze_impact(&baseline, &[], &[], &patch_unresolved).unwrap();
        assert_eq!(report_pos.newly_introduced.len(), 1);
        assert_eq!(
            report_pos.newly_introduced[0].rule_id,
            RULE_UNRESOLVED_NEW_REF
        );
        assert_eq!(report_pos.newly_introduced[0].grade, FindingGrade::A);

        // Negative control: newly inserted unit references live 제1조 -> 0 M4-UNRESOLVED-NEW-REF.
        let patch_resolved = LegislativePatch::PartialAmendOp {
            doc: doc("LAW-A"),
            effective_date: eff_date(),
            operations: vec![PartialAmendOp::InsertUnit {
                target: coord("LAW-A", "제12조"),
                text: "제1조의 목적에 따라 시행한다.".to_string(),
            }],
        };
        let report_neg = analyze_impact(&baseline, &[], &[], &patch_resolved).unwrap();
        assert!(report_neg.newly_introduced.is_empty());
    }

    #[test]
    fn positive_and_negative_control_span_mismatch_and_provenance() {
        let baseline = vec![live_unit("LAW-A", "제5조", "원래 문구이다.")];

        // Positive control: old_span does not exist -> M4-SPAN-MISMATCH diagnostic (not silent no-op).
        let patch_mismatch = LegislativePatch::PartialAmendOp {
            doc: doc("LAW-A"),
            effective_date: eff_date(),
            operations: vec![PartialAmendOp::ReplaceSpan {
                target: coord("LAW-A", "제5조"),
                old_span: "존재하지 않는 문구".to_string(),
                new_span: "변경 문구".to_string(),
            }],
        };
        let report_pos = analyze_impact(&baseline, &[], &[], &patch_mismatch).unwrap();
        assert_eq!(report_pos.newly_introduced.len(), 1);
        assert_eq!(report_pos.newly_introduced[0].rule_id, RULE_SPAN_MISMATCH);
        assert_eq!(report_pos.newly_introduced[0].grade, FindingGrade::A);

        // Negative control: old_span exists -> 0 M4-SPAN-MISMATCH.
        let patch_ok = LegislativePatch::PartialAmendOp {
            doc: doc("LAW-A"),
            effective_date: eff_date(),
            operations: vec![PartialAmendOp::ReplaceSpan {
                target: coord("LAW-A", "제5조"),
                old_span: "원래 문구".to_string(),
                new_span: "개정 문구".to_string(),
            }],
        };
        let report_neg = analyze_impact(&baseline, &[], &[], &patch_ok).unwrap();
        assert!(report_neg.newly_introduced.is_empty());

        // Provenance check (INV-02): DeleteUnit retains the unit with Lifecycle::Deleted.
        let patch_del = LegislativePatch::PartialAmendOp {
            doc: doc("LAW-A"),
            effective_date: eff_date(),
            operations: vec![PartialAmendOp::DeleteUnit {
                target: coord("LAW-A", "제5조"),
            }],
        };
        let patched = apply_legislative_patch(&baseline, &patch_del).unwrap();
        let deleted = patched.get(&coord("LAW-A", "제5조")).unwrap();
        assert_eq!(deleted.envelope.lifecycle, Lifecycle::Deleted);
        assert_eq!(deleted.text, "원래 문구이다.");
    }

    #[test]
    fn deterministic_byte_identical_replay_inv04() {
        let baseline_a = vec![
            live_unit("LAW-A", "제10조", "제10조 본문"),
            live_unit("LAW-A", "제20조", "세부사항은 대통령령으로 정한다."),
            live_unit("LAW-B", "제15조", "LAW-A 제10조를 준용한다."),
        ];
        // Reversed input order to verify canonical sorting invariance.
        let mut baseline_b = baseline_a.clone();
        baseline_b.reverse();

        let citations = vec![citation(
            coord("LAW-B", "제15조"),
            coord("LAW-A", "제10조"),
            "제10조",
        )];
        let delegations = vec![delegation(
            coord("LAW-A", "제20조"),
            None,
            "대통령령으로 정한다",
        )];
        let patch = LegislativePatch::PartialAmendOp {
            doc: doc("LAW-A"),
            effective_date: eff_date(),
            operations: vec![
                PartialAmendOp::DeleteUnit {
                    target: coord("LAW-A", "제10조"),
                },
                PartialAmendOp::DeleteUnit {
                    target: coord("LAW-A", "제20조"),
                },
            ],
        };

        let report_a = analyze_impact(&baseline_a, &citations, &delegations, &patch).unwrap();
        let report_b = analyze_impact(&baseline_b, &citations, &delegations, &patch).unwrap();

        let json_a = serde_json::to_vec(&report_a).unwrap();
        let json_b = serde_json::to_vec(&report_b).unwrap();
        assert_eq!(
            json_a, json_b,
            "INV-04: replay output must be byte-identical"
        );
    }
}
