//! M3 Phase 2: virtual-snapshot (`current ⊕ upcoming`) impact checker (`#5`).
//!
//! Evaluates a corpus projected onto a target effective date via [`crate::project_as_of`]
//! to proactively detect breaks in subordinate decrees, ministerial rules, administrative
//! rules, local ordinances, and cross-law references before the upcoming effective date:
//!
//! - [`RULE_M3_ORPHAN_CITATION`] (`M3-ORPHAN-CITATION`, [`FindingGrade::A`]): an in-force
//!   normative unit on `as_of` cites a target coordinate that is repealed, sunset, or
//!   missing in the `as_of` virtual snapshot (unless the caller itself was amended on or
//!   before `as_of` to remove that reference).
//! - [`RULE_M3_DELEGATION_GAP`] (`M3-DELEGATION-GAP`, [`FindingGrade::M`]): either (a) an
//!   in-force subordinate provision relies on an enabling parent unit that was repealed,
//!   sunset, or stripped of its matching delegation on `as_of` without a projected
//!   transitional savings clause (`부칙` 경과조치), or (b) an in-force enabling unit
//!   delegates to a linked subordinate target coordinate that is missing or not yet
//!   effective on `as_of`.
//! - [`RULE_M3_LIMIT_INVERSION`] (`M3-LIMIT-INVERSION`, [`FindingGrade::A`]): an in-force
//!   enabling/cited parent unit imposes an explicit numeric upper or lower limit (currency,
//!   duration in months/days/minutes, ratio/percentage, or headcount) on `as_of` that is
//!   violated by an in-force linked subordinate unit (`[sub_low, sub_high]` violates
//!   parent bound under exact 128-bit rational interval comparison).
//!
//! Invariants:
//! - Snapshot-relative `Lifecycle::Future` labels on projected winners are treated as
//!   in-force on `as_of` (`INV-04`, `INV-05`): [`crate::project_as_of`] is the sole
//!   temporal authority.
//! - Diffing between `baseline_as_of` and `target_as_of` matches findings by canonical
//!   logical document identity ([`crate::asof::normalize_doc_id`]), so `EFLAW_CURRENT_*`
//!   → `EFLAW_UPCOMING_*` `mst` rotation on unamended defects never causes spurious
//!   `newly_introduced` / `resolved` churn.
//! - Output is input-order independent and byte-identical on replay (`INV-04`, `INV-06`).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use klaw_spec::{
    AstUnit, CalendarDate, CitationEdge, CorpusKind, DelegationEdge, DelegationTargetKind, DocRole,
    DocUid, FindingGrade, FindingRecord, UnitCoord,
};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::asof::{
    corpus_rank, normalize_doc_id, project_as_of, raw_id_matches, AsOfError, AsOfProjection,
};
use crate::{format_coord, make_finding, sort_findings, OrdUnitCoord};

/// Rule ID emitted when an in-force unit on `as_of` cites a target coordinate that is
/// missing, repealed, or sunset in the `as_of` virtual snapshot.
pub const RULE_M3_ORPHAN_CITATION: &str = "M3-ORPHAN-CITATION";

/// Rule ID emitted when an enabling delegation and its subordinate norm fall out of sync
/// on `as_of` (orphaned subordinate basis without transitional `부칙` savings, or
/// unfulfilled/delayed subordinate target).
pub const RULE_M3_DELEGATION_GAP: &str = "M3-DELEGATION-GAP";

/// Rule ID emitted when an in-force subordinate norm exceeds a tightened statutory ceiling
/// or falls below a raised statutory floor on `as_of`.
pub const RULE_M3_LIMIT_INVERSION: &str = "M3-LIMIT-INVERSION";

/// Virtual-snapshot impact report at `target_as_of` (optionally diffed against `baseline_as_of`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsOfImpactReport {
    /// Target effective date evaluated (`current ⊕ upcoming` virtual snapshot).
    pub target_as_of: CalendarDate,
    /// Optional baseline date used to partition pre-existing vs newly introduced findings.
    pub baseline_as_of: Option<CalendarDate>,
    /// Projected target virtual snapshot accounting (`INV-03`, `INV-05`).
    pub target_projection: AsOfProjection,
    /// Projected baseline virtual snapshot when `baseline_as_of` was supplied.
    pub baseline_projection: Option<AsOfProjection>,
    /// All M3 findings active on `target_as_of` in canonical deterministic order (`INV-04`).
    pub target_findings: Vec<FindingRecord>,
    /// All M3 findings active on `baseline_as_of` (empty when `baseline_as_of` is `None`).
    pub baseline_findings: Vec<FindingRecord>,
    /// Findings newly introduced on `target_as_of` relative to `baseline_as_of`
    /// (equals `target_findings` when `baseline_as_of` is `None`).
    pub newly_introduced: Vec<FindingRecord>,
    /// Findings active on `baseline_as_of` that are resolved by `target_as_of`.
    pub resolved: Vec<FindingRecord>,
}

type LogicalCoordKey = (
    u8,
    String,
    String,
    Option<u32>,
    Option<String>,
    Option<String>,
);

/// Logical finding identity immune to `EFLAW_CURRENT_*` / `EFLAW_UPCOMING_*` `mst` rotation.
/// Includes `dimension_tag` for `M3-LIMIT-INVERSION` so distinct dimension inversions on
/// the same `(sub, parent)` pair do not collide.
type LogicalFindingKey = (String, LogicalCoordKey, Vec<LogicalCoordKey>, String);

fn logical_coord_key(coord: &UnitCoord) -> LogicalCoordKey {
    let UnitCoord(doc, art, para, item, sub) = coord;
    (
        corpus_rank(doc.corpus),
        normalize_doc_id(&doc.raw_id, &doc.mst),
        art.clone(),
        *para,
        item.clone(),
        sub.clone(),
    )
}

fn finding_dimension_tag(f: &FindingRecord) -> String {
    if f.rule_id == RULE_M3_LIMIT_INVERSION {
        if let Some(rest) = f.summary.strip_prefix('[') {
            if let Some(end) = rest.find(']') {
                return rest[..end].to_string();
            }
        }
    }
    String::new()
}

fn logical_finding_key(f: &FindingRecord) -> LogicalFindingKey {
    let mut rel: Vec<LogicalCoordKey> = f.related_coords.iter().map(logical_coord_key).collect();
    rel.sort();
    rel.dedup();
    (
        f.rule_id.clone(),
        logical_coord_key(&f.primary_coord),
        rel,
        finding_dimension_tag(f),
    )
}

/// Projects `corpus` onto `target_as_of` (and `baseline_as_of` if provided) and evaluates
/// M3 orphan citations, delegation gaps, and limit inversions.
pub fn analyze_as_of_impact(
    corpus: &[AstUnit],
    citations: &[CitationEdge],
    delegations: &[DelegationEdge],
    baseline_as_of: Option<CalendarDate>,
    target_as_of: CalendarDate,
) -> Result<AsOfImpactReport, AsOfError> {
    let target_projection = project_as_of(corpus, target_as_of)?;
    let target_findings =
        evaluate_projected_with_corpus(&target_projection, corpus, citations, delegations);

    let (baseline_projection, baseline_findings, newly_introduced, resolved) =
        if let Some(base_date) = baseline_as_of {
            let base_proj = project_as_of(corpus, base_date)?;
            let base_f = evaluate_projected_with_corpus(&base_proj, corpus, citations, delegations);

            let base_keys: BTreeSet<LogicalFindingKey> =
                base_f.iter().map(logical_finding_key).collect();
            let target_keys: BTreeSet<LogicalFindingKey> =
                target_findings.iter().map(logical_finding_key).collect();

            let mut newly: Vec<FindingRecord> = target_findings
                .iter()
                .filter(|f| !base_keys.contains(&logical_finding_key(f)))
                .cloned()
                .collect();
            sort_findings(&mut newly);

            let mut res: Vec<FindingRecord> = base_f
                .iter()
                .filter(|f| !target_keys.contains(&logical_finding_key(f)))
                .cloned()
                .collect();
            sort_findings(&mut res);

            (Some(base_proj), base_f, newly, res)
        } else {
            (None, Vec::new(), target_findings.clone(), Vec::new())
        };

    Ok(AsOfImpactReport {
        target_as_of,
        baseline_as_of,
        target_projection,
        baseline_projection,
        target_findings,
        baseline_findings,
        newly_introduced,
        resolved,
    })
}

/// Evaluates an already-projected [`AsOfProjection`] for M3 findings.
pub fn evaluate_projected_snapshot(
    projection: &AsOfProjection,
    citations: &[CitationEdge],
    delegations: &[DelegationEdge],
) -> Vec<FindingRecord> {
    evaluate_projected_with_corpus(projection, &projection.units, citations, delegations)
}

fn evaluate_projected_with_corpus(
    projection: &AsOfProjection,
    full_corpus: &[AstUnit],
    citations: &[CitationEdge],
    delegations: &[DelegationEdge],
) -> Vec<FindingRecord> {
    let mut findings = Vec::new();
    evaluate_m3_orphan_citations(projection, citations, &mut findings);
    evaluate_m3_delegation_gaps(projection, full_corpus, delegations, &mut findings);
    evaluate_m3_limit_inversions(projection, citations, delegations, &mut findings);
    sort_findings(&mut findings);
    findings
}

fn is_normative_unit(u: &AstUnit) -> bool {
    !u.envelope.is_context_skeleton
        && !matches!(
            u.envelope.doc_role,
            DocRole::HistoricalEdition | DocRole::EnglishTranslation
        )
        && !is_deletion_stub_text(&u.text)
}

/// Recognizes bare statutory deletion stubs such as `"제53조 삭제 <2026. 6. 1.>"` or
/// `"② 삭제"` so un-tombstoned deletion placeholders are never treated as live norms.
fn is_deletion_stub_text(text: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(
            r"^\s*(?:제\s*\d+\s*조(?:의\s*\d+)?\s*)?(?:[①-⑳]|\d+\.|[가-하]\.)?\s*삭제(?:\s*<[^>]*>|\s*\[[^\]]*\])?\s*\.?\s*$",
        )
        .expect("deletion stub regex must compile")
    });
    re.is_match(text)
}

/// Collects all projected normative units matching `coord` at its specified granularity
/// (supporting articles decomposed into paragraphs/items by `klaw-xml`).
fn collect_matching_units<'a>(
    projection: &'a AsOfProjection,
    coord: &UnitCoord,
) -> Vec<&'a AstUnit> {
    let UnitCoord(q_doc, q_art, q_para, q_item, q_sub) = coord;
    projection
        .units
        .iter()
        .filter(|u| {
            if !is_normative_unit(u) {
                return false;
            }
            let UnitCoord(u_doc, u_art, u_para, u_item, u_sub) = &u.coord;
            if u_doc.corpus != q_doc.corpus
                || !raw_id_matches(u_doc, &q_doc.raw_id)
                || u_art != q_art
            {
                return false;
            }
            if let Some(s) = q_sub {
                (q_para.is_none() || u_para == q_para)
                    && (q_item.is_none() || u_item == q_item)
                    && u_sub.as_ref() == Some(s)
            } else if let Some(i) = q_item {
                (q_para.is_none() || u_para == q_para) && u_item.as_ref() == Some(i)
            } else if let Some(p) = q_para {
                u_para == &Some(*p)
            } else {
                true
            }
        })
        .collect()
}

fn same_edition(a: &DocUid, b: &DocUid) -> bool {
    a.eff_date == b.eff_date && a.mst == b.mst
}

/// Returns the projected caller unit(s) when in force on `as_of` and still carrying
/// the edge's `raw_ref` (handling `klaw-xml` paragraph decomposition when `from` is
/// article-level, while protecting against stale edges after an upcoming caller amendment).
fn resolve_active_callers<'a>(
    projection: &'a AsOfProjection,
    from: &UnitCoord,
    raw_ref: &str,
) -> Vec<&'a AstUnit> {
    let matches = collect_matching_units(projection, from);
    if matches.is_empty() {
        return Vec::new();
    }
    let has_ref = !raw_ref.trim().is_empty();
    if has_ref {
        let with_text: Vec<&'a AstUnit> = matches
            .iter()
            .copied()
            .filter(|u| u.text.contains(raw_ref))
            .collect();
        if !with_text.is_empty() {
            return with_text;
        }
        // If every matched unit belongs to a different edition than `from` and none
        // contains `raw_ref`, the citation was amended away (or not yet enacted).
        if matches.iter().all(|u| !same_edition(&u.coord.0, &from.0)) {
            return Vec::new();
        }
    }
    vec![matches[0]]
}

// ---------------------------------------------------------------------------
// 1. M3-ORPHAN-CITATION
// ---------------------------------------------------------------------------

/// Total-order key over citation edges so edition-duplicate edges are always processed in
/// the same order regardless of caller input order (`INV-04`, `INV-06`).
fn citation_edge_total_key(
    edge: &CitationEdge,
) -> (OrdUnitCoord, Option<OrdUnitCoord>, &str, &str) {
    (
        OrdUnitCoord(edge.from.clone()),
        edge.to.clone().map(OrdUnitCoord),
        edge.raw_ref.as_str(),
        edge.id.0.as_str(),
    )
}

fn evaluate_m3_orphan_citations(
    projection: &AsOfProjection,
    citations: &[CitationEdge],
    out: &mut Vec<FindingRecord>,
) {
    let mut ordered: Vec<&CitationEdge> = citations.iter().collect();
    ordered.sort_by(|a, b| citation_edge_total_key(a).cmp(&citation_edge_total_key(b)));
    let mut seen: BTreeSet<(LogicalCoordKey, LogicalCoordKey, String)> = BTreeSet::new();

    for edge in ordered {
        let callers = resolve_active_callers(projection, &edge.from, &edge.raw_ref);
        if callers.is_empty() {
            continue;
        }
        let Some(target) = &edge.to else {
            continue;
        };
        let resolved_targets = collect_matching_units(projection, target);
        if resolved_targets.is_empty() {
            let target_absent = canonicalize_absent_coord(target, projection.as_of);
            for caller in callers {
                let dedup_key = (
                    logical_coord_key(&caller.coord),
                    logical_coord_key(&target_absent),
                    edge.raw_ref.clone(),
                );
                if !seen.insert(dedup_key) {
                    continue;
                }
                let target_canon = format_coord(&target_absent);
                let caller_canon = canonical_display_coord(&caller.coord);
                let finding = make_finding(
                    RULE_M3_ORPHAN_CITATION,
                    FindingGrade::A,
                    caller.coord.clone(),
                    vec![target_absent.clone()],
                    format!(
                        "In-force unit {caller_canon} ({}) cites {target_canon}, which is repealed or absent as of {}",
                        edge.raw_ref, projection.as_of
                    ),
                );
                out.push(finding);
            }
        }
    }
}

fn canonical_display_coord(coord: &UnitCoord) -> String {
    let mut norm_coord = coord.clone();
    norm_coord.0.raw_id = normalize_doc_id(&coord.0.raw_id, &coord.0.mst);
    format_coord(&norm_coord)
}

/// Canonicalizes an absent (not projected on `as_of`) coordinate into an edition-independent
/// coordinate: `EFLAW_CURRENT_*` / `EFLAW_UPCOMING_*` prefixes and `_{mst}` suffixes are
/// stripped, and `mst` / `eff_date` are neutralized to the evaluated snapshot date. Findings
/// that carry an absent coordinate therefore never depend on which edition's edge was seen
/// first and stay byte-identical on replay (`INV-04`, `INV-06`).
fn canonicalize_absent_coord(coord: &UnitCoord, as_of: CalendarDate) -> UnitCoord {
    let UnitCoord(doc, art, para, item, sub) = coord;
    UnitCoord(
        DocUid {
            corpus: doc.corpus,
            raw_id: normalize_doc_id(&doc.raw_id, &doc.mst),
            mst: String::new(),
            eff_date: as_of,
        },
        art.clone(),
        *para,
        item.clone(),
        sub.clone(),
    )
}

// ---------------------------------------------------------------------------
// 2. M3-DELEGATION-GAP
// ---------------------------------------------------------------------------

fn target_nouns_for_kind(kind: DelegationTargetKind) -> &'static [&'static str] {
    match kind {
        DelegationTargetKind::PresidentialDecree => &["대통령령"],
        DelegationTargetKind::PrimeMinisterialOrdinance => &["총리령"],
        DelegationTargetKind::MinisterialOrdinance => &["부령", "시행규칙"],
        DelegationTargetKind::LocalOrdinance => &["조례", "자치규칙", "교육규칙"],
        DelegationTargetKind::AdminRule => &["고시", "훈령", "예규", "지침", "행정규칙"],
        DelegationTargetKind::Unspecified => &[
            "대통령령",
            "총리령",
            "부령",
            "시행규칙",
            "조례",
            "규칙",
            "고시",
            "훈령",
            "예규",
            "지침",
        ],
    }
}

fn clause_negates_delegation(after_noun: &str) -> bool {
    let clause = after_noun.split(['.', ';', '\n']).next().unwrap_or("");
    let double_neg = [
        "금지하는 것은 아니",
        "금지하는 것이 아니",
        "금지하는 바는 아니",
        "허용하지 아니하는 것은 아니",
        "아니라고 할 수 없",
        "아니라 할 수 없",
        "아니라 볼 수 없",
        "아닌 것은 아니",
        "아닌 것이 아니",
    ]
    .iter()
    .any(|dn| clause.contains(dn));
    if double_neg {
        return false;
    }
    [
        "정할 수 없",
        "정할수 없",
        "정하지 아니",
        "정하지 않",
        "정해서는 아니",
        "정하여서는 아니",
        "정해서는 안",
        "정하여서는 안",
        "정하는 것은 금지",
        "정하는 것을 금지",
        "정하는 바를 금지",
        "정하는 것을 허용하지",
        "정하는 것은 허용되지",
        "정하는 것을 허가할 수 없",
        "정하는 것이 아니다",
        "정하는 것은 아니다",
        "정하는 바는 아니다",
    ]
    .iter()
    .any(|neg| clause.contains(neg))
}

fn delegation_kind_regex(kind: DelegationTargetKind) -> &'static Regex {
    static RE_PRES: OnceLock<Regex> = OnceLock::new();
    static RE_PM: OnceLock<Regex> = OnceLock::new();
    static RE_MIN: OnceLock<Regex> = OnceLock::new();
    static RE_ORD: OnceLock<Regex> = OnceLock::new();
    static RE_ADM: OnceLock<Regex> = OnceLock::new();
    static RE_ANY: OnceLock<Regex> = OnceLock::new();

    macro_rules! build_deleg_re {
        ($head:expr) => {
            Regex::new(concat!(
                $head,
                r"(?:[\s,ㆍ·]*(?:또는|및|이나|나|와|과)\s*[가-힣]+)*(?:\s*별표\s*\d+)?\s*",
                r"(?:으로써만|으로써|으로만|으로|로써만|로써|로만|로|에서만|에서는|에서|만이|이|가|에\s*의하여|에\s*의해)\s*",
                r"(?:(?:따로|별도로|직접)\s*)?",
                r"(?:정하(?:는|도록|여\s*고시)|정한(?:다|\b|[^가-힣])|정할\s*수\s*있|위임한|고시하(?:는|여)|고시한)",
            ))
            .expect("delegation kind regex must compile")
        };
    }

    match kind {
        DelegationTargetKind::PresidentialDecree => {
            RE_PRES.get_or_init(|| build_deleg_re!(r"대통령령"))
        }
        DelegationTargetKind::PrimeMinisterialOrdinance => {
            RE_PM.get_or_init(|| build_deleg_re!(r"총리령"))
        }
        DelegationTargetKind::MinisterialOrdinance => {
            // Exclude `조례시행규칙` / `교육규칙` so municipal rules never masquerade as MinisterialOrdinance.
            RE_MIN.get_or_init(|| build_deleg_re!(r"(?:[가-힣]*부령|시행규칙)"))
        }
        DelegationTargetKind::LocalOrdinance => {
            RE_ORD.get_or_init(|| build_deleg_re!(r"(?:[가-힣]*조례|자치규칙|교육규칙|조례시행규칙)"))
        }
        DelegationTargetKind::AdminRule => {
            RE_ADM.get_or_init(|| build_deleg_re!(r"(?:고시|훈령|예규|지침|행정규칙)"))
        }
        DelegationTargetKind::Unspecified => RE_ANY.get_or_init(|| {
            build_deleg_re!(
                r"(?:대통령령|총리령|[가-힣]*부령|시행규칙|[가-힣]*조례|[가-힣]*규칙|고시|훈령|예규|지침|행정규칙)"
            )
        }),
    }
}

fn has_active_delegation_for_kind(
    text: &str,
    kind: DelegationTargetKind,
    raw_phrase: &str,
) -> bool {
    let re = delegation_kind_regex(kind);
    for m in re.find_iter(text) {
        if kind == DelegationTargetKind::MinisterialOrdinance {
            let matched = m.as_str();
            if matched.starts_with("시행규칙") && m.start() > 0 {
                let prefix = &text[..m.start()];
                if prefix.ends_with("조례") || prefix.ends_with("조례 ") || prefix.ends_with("교육")
                {
                    continue;
                }
            }
        }
        let after_start = &text[m.start()..];
        if !clause_negates_delegation(after_start) {
            return true;
        }
    }
    kind == DelegationTargetKind::Unspecified
        && !raw_phrase.trim().is_empty()
        && text.contains(raw_phrase)
        && !clause_negates_delegation(text)
}

/// Checks whether the projected parent document carries an in-force `부칙` transitional
/// savings clause preserving subordinate norms enacted under `enabling_art` / `to_kind`.
///
/// Leading addendum article headers (`제2조(경과조치)`) are stripped first so they never
/// collide with main-Act article numbers, and article-specific transitional sentences
/// (`종전의 제20조에 따른...`) only save the named article(s) (`제20조` != `제20조의2` != `제25조`).
fn has_transitional_addendum_savings(
    projection: &AsOfProjection,
    parent_doc: &DocUid,
    enabling_art: &str,
    to_kind: DelegationTargetKind,
) -> bool {
    static RE_ADD_HDR: OnceLock<Regex> = OnceLock::new();
    static RE_ART_TOK: OnceLock<Regex> = OnceLock::new();

    let re_hdr = RE_ADD_HDR.get_or_init(|| {
        Regex::new(r"^\s*(?:부칙\s*(?:<[^>]*>\s*)?)?제\s*\d+\s*조(?:의\s*\d+)?\s*(?:\([^)]*\))?\s*")
            .unwrap()
    });
    let re_art = RE_ART_TOK.get_or_init(|| Regex::new(r"제\s*(\d+)\s*조(?:의\s*(\d+))?").unwrap());

    let triggers = [
        "종전의",
        "경과조치",
        "이 법 시행 당시",
        "개정규정에도 불구하고",
    ];
    let savings_preds = [
        "효력을 가진다",
        "효력을 유지",
        "유효하다",
        "유효한 것으로",
        "종전의 규정에 따른다",
        "종전의 예에 따른다",
        "정한 것으로 본다",
        "적용한다",
    ];
    let termination_preds = ["효력을 잃는다", "폐지한다", "효력을 상실"];

    for u in &projection.units {
        if u.coord.0.corpus != parent_doc.corpus
            || !raw_id_matches(&u.coord.0, &parent_doc.raw_id)
            || !u.coord.1.starts_with("부칙")
        {
            continue;
        }
        for sent in u.text.split(['.', '\n']) {
            let trimmed = sent.trim();
            if trimmed.is_empty() {
                continue;
            }
            let has_trigger = triggers.iter().any(|t| trimmed.contains(t));
            let has_save = savings_preds.iter().any(|p| trimmed.contains(p));
            let has_term = termination_preds.iter().any(|p| trimmed.contains(p));
            if !has_trigger || !has_save || has_term {
                continue;
            }
            let body = re_hdr.replace(trimmed, "");
            let cited_arts: Vec<String> = re_art
                .captures_iter(&body)
                .map(|c| match c.get(2) {
                    Some(sub) => format!("제{}조의{}", &c[1], sub.as_str()),
                    None => format!("제{}조", &c[1]),
                })
                .collect();
            if !cited_arts.is_empty() {
                if !enabling_art.is_empty() && cited_arts.iter().any(|a| a == enabling_art) {
                    return true;
                }
            } else if target_nouns_for_kind(to_kind)
                .iter()
                .any(|n| body.contains(n))
            {
                return true;
            }
        }
    }
    false
}

fn had_prior_or_active_edition_by_as_of(
    full_corpus: &[AstUnit],
    coord: &UnitCoord,
    as_of: CalendarDate,
) -> bool {
    let target_key = logical_coord_key(coord);
    if coord.0.eff_date <= as_of {
        return true;
    }
    full_corpus
        .iter()
        .any(|u| u.envelope.valid_window.from <= as_of && logical_coord_key(&u.coord) == target_key)
}

fn delegation_kind_rank(kind: DelegationTargetKind) -> u8 {
    match kind {
        DelegationTargetKind::PresidentialDecree => 1,
        DelegationTargetKind::PrimeMinisterialOrdinance => 2,
        DelegationTargetKind::MinisterialOrdinance => 3,
        DelegationTargetKind::LocalOrdinance => 4,
        DelegationTargetKind::AdminRule => 5,
        DelegationTargetKind::Unspecified => 6,
    }
}

/// Total-order key over delegation edges so edition-duplicate edges are always processed
/// in the same order regardless of caller input order (`INV-04`, `INV-06`).
fn delegation_edge_total_key(
    edge: &DelegationEdge,
) -> (OrdUnitCoord, Option<OrdUnitCoord>, u8, &str, &str) {
    (
        OrdUnitCoord(edge.from.clone()),
        edge.to.clone().map(OrdUnitCoord),
        delegation_kind_rank(edge.to_kind),
        edge.raw_phrase.as_str(),
        edge.id.0.as_str(),
    )
}

fn evaluate_m3_delegation_gaps(
    projection: &AsOfProjection,
    full_corpus: &[AstUnit],
    delegations: &[DelegationEdge],
    out: &mut Vec<FindingRecord>,
) {
    let mut ordered: Vec<&DelegationEdge> = delegations.iter().collect();
    ordered.sort_by(|a, b| delegation_edge_total_key(a).cmp(&delegation_edge_total_key(b)));
    let mut seen: BTreeSet<(LogicalCoordKey, Option<LogicalCoordKey>, u8)> = BTreeSet::new();

    for edge in ordered {
        let enabling_units = collect_matching_units(projection, &edge.from);
        let enabling_active_deleg = enabling_units
            .iter()
            .any(|u| has_active_delegation_for_kind(&u.text, edge.to_kind, &edge.raw_phrase));

        let kind_code = delegation_kind_rank(edge.to_kind);

        if let Some(sub_target) = &edge.to {
            let sub_units = collect_matching_units(projection, sub_target);
            match (enabling_active_deleg, !sub_units.is_empty()) {
                (true, true) | (false, false) => {}
                (false, true) => {
                    if has_transitional_addendum_savings(
                        projection,
                        &edge.from.0,
                        &edge.from.1,
                        edge.to_kind,
                    ) {
                        continue;
                    }
                    let primary = sub_units[0].coord.clone();
                    let related_enabling = enabling_units
                        .first()
                        .map(|u| u.coord.clone())
                        .unwrap_or_else(|| canonicalize_absent_coord(&edge.from, projection.as_of));
                    let dedup_key = (
                        logical_coord_key(&primary),
                        Some(logical_coord_key(&related_enabling)),
                        kind_code,
                    );
                    if !seen.insert(dedup_key) {
                        continue;
                    }
                    let reason = if enabling_units.is_empty() {
                        "enabling unit is repealed or absent"
                    } else {
                        "enabling unit lost its matching delegation"
                    };
                    out.push(make_finding(
                        RULE_M3_DELEGATION_GAP,
                        FindingGrade::M,
                        primary.clone(),
                        vec![related_enabling.clone()],
                        format!(
                            "Subordinate unit {} relies on {} ({:?}), but {} as of {}",
                            canonical_display_coord(&primary),
                            canonical_display_coord(&related_enabling),
                            edge.to_kind,
                            reason,
                            projection.as_of
                        ),
                    ));
                }
                (true, false) => {
                    let primary = enabling_units[0].coord.clone();
                    let related_absent = canonicalize_absent_coord(sub_target, projection.as_of);
                    let dedup_key = (
                        logical_coord_key(&primary),
                        Some(logical_coord_key(&related_absent)),
                        kind_code,
                    );
                    if !seen.insert(dedup_key) {
                        continue;
                    }
                    out.push(make_finding(
                        RULE_M3_DELEGATION_GAP,
                        FindingGrade::M,
                        primary.clone(),
                        vec![related_absent.clone()],
                        format!(
                            "Enabling unit {} delegates to {:?} ({}), but target {} is missing or not yet effective as of {}",
                            canonical_display_coord(&primary),
                            edge.to_kind,
                            edge.raw_phrase,
                            canonical_display_coord(&related_absent),
                            projection.as_of
                        ),
                    ));
                }
            }
        } else {
            // Unlinked delegation edge (`edge.to == None`): detect loss or repeal of an
            // already-enacted enabling delegation without transitional addendum coverage.
            if enabling_active_deleg {
                continue;
            }
            if enabling_units.is_empty()
                && !had_prior_or_active_edition_by_as_of(full_corpus, &edge.from, projection.as_of)
            {
                continue;
            }
            if has_transitional_addendum_savings(
                projection,
                &edge.from.0,
                &edge.from.1,
                edge.to_kind,
            ) {
                continue;
            }
            let primary = enabling_units
                .first()
                .map(|u| u.coord.clone())
                .unwrap_or_else(|| canonicalize_absent_coord(&edge.from, projection.as_of));
            let dedup_key = (logical_coord_key(&primary), None, kind_code);
            if !seen.insert(dedup_key) {
                continue;
            }
            let reason = if enabling_units.is_empty() {
                "enabling unit is repealed or absent"
            } else {
                "enabling unit lost its matching delegation"
            };
            out.push(make_finding(
                RULE_M3_DELEGATION_GAP,
                FindingGrade::M,
                primary.clone(),
                vec![],
                format!(
                    "Delegation from {} ({:?}, {}): {} as of {}",
                    canonical_display_coord(&primary),
                    edge.to_kind,
                    edge.raw_phrase,
                    reason,
                    projection.as_of
                ),
            ));
        }
    }
}

// ---------------------------------------------------------------------------
// 3. M3-LIMIT-INVERSION (exact 128-bit rational interval comparison)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum LimitDimension {
    CurrencyKrw,
    DurationMonths,
    DurationDays,
    DurationMinutes,
    Ratio,
    Count,
}

impl LimitDimension {
    fn tag(self) -> &'static str {
        match self {
            Self::CurrencyKrw => "KRW",
            Self::DurationMonths => "MONTHS",
            Self::DurationDays => "DAYS",
            Self::DurationMinutes => "MINUTES",
            Self::Ratio => "RATIO",
            Self::Count => "COUNT",
        }
    }
}

#[derive(Debug, Clone, Copy, Eq)]
struct Rational128 {
    num: i128,
    den: i128,
}

fn gcd_i128(mut a: i128, mut b: i128) -> i128 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    if a == 0 {
        1
    } else {
        a
    }
}

impl Rational128 {
    fn new(num: i128, den: i128) -> Option<Self> {
        if den <= 0 || num < 0 {
            return None;
        }
        let g = gcd_i128(num, den);
        Some(Self {
            num: num / g,
            den: den / g,
        })
    }

    fn int(v: i128) -> Option<Self> {
        Self::new(v, 1)
    }

    fn mul_int(self, m: i128) -> Option<Self> {
        Self::new(self.num.checked_mul(m)?, self.den)
    }

    fn add(self, other: Self) -> Option<Self> {
        Self::new(
            self.num
                .checked_mul(other.den)?
                .checked_add(other.num.checked_mul(self.den)?)?,
            self.den.checked_mul(other.den)?,
        )
    }

    fn display_with_dim(self, dim: LimitDimension) -> String {
        // Decimal quantities (`1.5일`) keep their exact fraction instead of truncating.
        let v = if self.den == 1 {
            format!("{}", self.num)
        } else {
            format!("{}/{}", self.num, self.den)
        };
        match dim {
            LimitDimension::CurrencyKrw => format!("{v}원"),
            LimitDimension::DurationMonths => format!("{v}개월"),
            LimitDimension::DurationDays => format!("{v}일"),
            LimitDimension::DurationMinutes => format!("{v}분"),
            LimitDimension::Count => format!("{v}명"),
            LimitDimension::Ratio => {
                if (self.num * 100) % self.den == 0 {
                    format!("{}%", (self.num * 100) / self.den)
                } else {
                    format!("{}/{}", self.num, self.den)
                }
            }
        }
    }
}

impl PartialEq for Rational128 {
    fn eq(&self, other: &Self) -> bool {
        self.num == other.num && self.den == other.den
    }
}

impl Ord for Rational128 {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.num * other.den).cmp(&(other.num * self.den))
    }
}

impl PartialOrd for Rational128 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BoundValue {
    val: Rational128,
    strict: bool,
}

#[derive(Debug, Clone, Default)]
struct ExtractedDimBounds {
    /// Explicit statutory upper bounds (`이하`, `이내`, `미만`, `초과할 수 없다`, ...).
    explicit_uppers: Vec<BoundValue>,
    /// Explicit statutory lower bounds (`이상`, `초과`, ...).
    explicit_lowers: Vec<BoundValue>,
    /// Fixed concrete values (`800만원으로 한다`, `3년으로 한다`, ...).
    fixed_values: Vec<Rational128>,
}

impl ExtractedDimBounds {
    /// Most permissive upper bound stated in a parent unit (`max` value; inclusive beats strict).
    fn permissive_parent_upper(&self) -> Option<BoundValue> {
        self.explicit_uppers.iter().copied().max_by(|a, b| {
            a.val
                .cmp(&b.val)
                .then_with(|| (!a.strict).cmp(&(!b.strict)))
        })
    }

    /// Most permissive lower bound stated in a parent unit (`min` value; inclusive beats strict).
    fn permissive_parent_lower(&self) -> Option<BoundValue> {
        self.explicit_lowers
            .iter()
            .copied()
            .min_by(|a, b| a.val.cmp(&b.val).then_with(|| a.strict.cmp(&b.strict)))
    }

    /// Maximum quantity prescribed or authorized by a subordinate unit.
    fn subordinate_max_upper(&self) -> Option<BoundValue> {
        let mut cands = self.explicit_uppers.clone();
        for &v in &self.fixed_values {
            cands.push(BoundValue {
                val: v,
                strict: false,
            });
        }
        cands.into_iter().max_by(|a, b| {
            a.val
                .cmp(&b.val)
                .then_with(|| (!a.strict).cmp(&(!b.strict)))
        })
    }

    /// Minimum quantity prescribed or required by a subordinate unit.
    fn subordinate_min_lower(&self) -> Option<BoundValue> {
        let mut cands = self.explicit_lowers.clone();
        for &v in &self.fixed_values {
            cands.push(BoundValue {
                val: v,
                strict: false,
            });
        }
        cands
            .into_iter()
            .min_by(|a, b| a.val.cmp(&b.val).then_with(|| a.strict.cmp(&b.strict)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoundPolarity {
    Upper { strict: bool },
    Lower { strict: bool },
    Fixed,
}

fn mask_non_quantity_spans(text: &str, is_subordinate: bool) -> String {
    static RE_AMEND_TAG: OnceLock<Regex> = OnceLock::new();
    static RE_CAL_DATE: OnceLock<Regex> = OnceLock::new();
    static RE_STANDALONE_YEAR: OnceLock<Regex> = OnceLock::new();
    static RE_LAW_REF_GLOSS: OnceLock<Regex> = OnceLock::new();
    static RE_LAW_REF: OnceLock<Regex> = OnceLock::new();
    static RE_NEG_DELTA: OnceLock<Regex> = OnceLock::new();

    let re_amend = RE_AMEND_TAG.get_or_init(|| {
        Regex::new(r"<[0-9.\s,]+>|\[(?:전문개정|본조신설|제목개정|일부개정|시행일)[^\]]*\]")
            .unwrap()
    });
    let re_date = RE_CAL_DATE.get_or_init(|| {
        Regex::new(r"\d{4}\s*년\s*\d{1,2}\s*월(?:\s*\d{1,2}\s*일)?|\d{1,2}\s*월\s*\d{1,2}\s*일")
            .unwrap()
    });
    // Standalone Gregorian year (`2026년`, `2026년도`) is a calendar year, not a duration in
    // months. The non-digit prefix keeps the match from starting inside a longer number.
    let re_year = RE_STANDALONE_YEAR
        .get_or_init(|| Regex::new(r"(^|[^0-9])(?:18|19|20|21)\d{2}\s*년").unwrap());
    let re_gloss = RE_LAW_REF_GLOSS.get_or_init(|| {
        Regex::new(r"제\s*\d+\s*조(?:의\s*\d+)?(?:\s*제\s*\d+\s*항)?\s*\([^)]*\)").unwrap()
    });
    let re_ref = RE_LAW_REF.get_or_init(|| {
        Regex::new(
            r"제\s*\d+\s*(?:조(?:의\s*\d+)?|항|호(?:의\s*\d+)?|편|장|절|관)|(?:별표|별지)\s*(?:제\s*)?\d+",
        )
        .unwrap()
    });
    let re_neg = RE_NEG_DELTA
        .get_or_init(|| Regex::new(r"(?:[-△▲]\s*\d[\d,]*(?:\s*[억만천백십])*\s*원)").unwrap());

    let mut s = re_amend.replace_all(text, " ").into_owned();
    s = re_date.replace_all(&s, " ").into_owned();
    s = re_year.replace_all(&s, "${1} ").into_owned();
    if is_subordinate {
        s = re_gloss.replace_all(&s, " ").into_owned();
    }
    s = re_ref.replace_all(&s, " ").into_owned();
    s = re_neg.replace_all(&s, " ").into_owned();
    s
}

fn parse_korean_small_digit(s: &str) -> Option<i128> {
    match s.trim() {
        "" => None,
        "일" => Some(1),
        "이" => Some(2),
        "삼" => Some(3),
        "사" => Some(4),
        "오" => Some(5),
        "육" | "륙" => Some(6),
        "칠" => Some(7),
        "팔" => Some(8),
        "구" => Some(9),
        "십" => Some(10),
        other => {
            let cleaned: String = other.chars().filter(|c| *c != ',').collect();
            cleaned.parse::<i128>().ok()
        }
    }
}

/// Parses compound Korean statutory numbers such as `"1억 5천만"`, `"1,000만"`, `"500만"`,
/// `"오백만"`, `"1천만"`, `"천만"`, `"50,000"`.
fn parse_korean_number(raw: &str) -> Option<i128> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let mut total: i128 = 0;

    if let Some((lhs, rhs)) = s.split_once('억') {
        let coef = if lhs.trim().is_empty() {
            1
        } else {
            parse_sub_eok(lhs.trim())?
        };
        total = total.checked_add(coef.checked_mul(100_000_000)?)?;
        s = rhs.trim();
    }
    if !s.is_empty() {
        if let Some((lhs, rhs)) = s.split_once('만') {
            let coef = if lhs.trim().is_empty() {
                1
            } else {
                parse_sub_eok(lhs.trim())?
            };
            total = total.checked_add(coef.checked_mul(10_000)?)?;
            s = rhs.trim();
        }
    }
    if !s.is_empty() {
        total = total.checked_add(parse_sub_eok(s)?)?;
    }
    Some(total)
}

fn parse_sub_eok(raw: &str) -> Option<i128> {
    let s = raw.trim();
    if s.is_empty() {
        return Some(0);
    }
    let cleaned: String = s
        .chars()
        .filter(|c| *c != ',' && !c.is_whitespace())
        .collect();
    if let Ok(v) = cleaned.parse::<i128>() {
        return Some(v);
    }
    let mut rem = cleaned.as_str();
    let mut acc: i128 = 0;
    for (unit_ch, mult) in [('천', 1000_i128), ('백', 100_i128), ('십', 10_i128)] {
        if let Some((lhs, rhs)) = rem.split_once(unit_ch) {
            let d = if lhs.is_empty() {
                1
            } else {
                parse_korean_small_digit(lhs)?
            };
            acc = acc.checked_add(d.checked_mul(mult)?)?;
            rem = rhs;
        }
    }
    if !rem.is_empty() {
        acc = acc.checked_add(parse_korean_small_digit(rem)?)?;
    }
    Some(acc)
}

/// Parses one plain quantity token as an exact rational: comma-grouped or decimal Arabic
/// numerals (`1,000`, `1.5`, `1,000.5`) or a Korean numeral (`오백`).
fn parse_quantity_rational(raw: &str) -> Option<Rational128> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        let cleaned: String = s.chars().filter(|c| *c != ',').collect();
        let (num, den) = parse_decimal_i128(&cleaned)?;
        Rational128::new(num, den)
    } else {
        Rational128::int(parse_korean_number(s)?)
    }
}

fn parse_sub_eok_rational(raw: &str) -> Option<Rational128> {
    let s = raw.trim();
    if s.is_empty() {
        return Rational128::int(0);
    }
    if !s.contains(['천', '백', '십']) {
        return parse_quantity_rational(s);
    }
    let mut rem = s;
    let mut acc = Rational128::int(0)?;
    for (unit_ch, mult) in [('천', 1000_i128), ('백', 100_i128), ('십', 10_i128)] {
        if let Some((lhs, rhs)) = rem.split_once(unit_ch) {
            let coef = if lhs.trim().is_empty() {
                Rational128::int(1)?
            } else {
                parse_quantity_rational(lhs)?
            };
            acc = acc.add(coef.mul_int(mult)?)?;
            rem = rhs;
        }
    }
    if !rem.trim().is_empty() {
        acc = acc.add(parse_quantity_rational(rem)?)?;
    }
    Some(acc)
}

/// Rational counterpart of [`parse_korean_number`] for decimal coefficients such as
/// `1.5만` / `1.5억` (and comma-grouped `1,000만`).
fn parse_korean_number_rational(raw: &str) -> Option<Rational128> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let mut total = Rational128::int(0)?;
    if let Some((lhs, rhs)) = s.split_once('억') {
        let coef = if lhs.trim().is_empty() {
            Rational128::int(1)?
        } else {
            parse_sub_eok_rational(lhs)?
        };
        total = total.add(coef.mul_int(100_000_000)?)?;
        s = rhs.trim();
    }
    if !s.is_empty() {
        if let Some((lhs, rhs)) = s.split_once('만') {
            let coef = if lhs.trim().is_empty() {
                Rational128::int(1)?
            } else {
                parse_sub_eok_rational(lhs)?
            };
            total = total.add(coef.mul_int(10_000)?)?;
            s = rhs.trim();
        }
    }
    if !s.is_empty() {
        total = total.add(parse_sub_eok_rational(s)?)?;
    }
    Some(total)
}

fn has_exceed_negation(t: &str) -> bool {
    [
        "수 없",
        "수없",
        "수는 없",
        "수도 없",
        "아니 된",
        "아니된",
        "아니 되",
        "아니 됨",
        "아니됨",
        "아니 될",
        "아니될",
        "안 된",
        "안된",
        "안 되",
        "안되",
        "안 됨",
        "안됨",
        "안 될",
        "안될",
        "아니한",
        "아니하",
        "않는",
        "않다",
        "않으",
        "않도",
        "않게",
        "않고",
        "않음",
        "않을",
        "않아",
        "못한",
        "못하",
        "못할",
        "못함",
        "못 할",
        "못 함",
        "금지",
    ]
    .iter()
    .any(|neg| t.contains(neg))
}

/// The slice of `t` in which a negation marker attaches to the exceed predicate: up to the
/// first clause boundary (`경우`, `때`, `이후`, `다음`, `후`, `날부터`). A negation in a later
/// predicate (`45일을 초과할 경우 보고할 수 없다`) therefore does not turn the exceed clause
/// into an inclusive upper bound, which it still is for `초과할 수 없다`/`초과하면 안 된다`.
fn exceed_negation_scope(t: &str) -> &str {
    let mut end = t.len();
    for boundary in ["경우", "때", "이후", "다음", "후", "날부터"] {
        if let Some(pos) = t.find(boundary) {
            end = end.min(pos);
        }
    }
    &t[..end]
}

/// True when the tail after an adnominal exceed form (`초과할`, `초과한`, `넘을`, `넘은`)
/// continues as a bound noun or clause continuation (`초과할 경우`, `초과할 수 있다`,
/// `초과한경우`, `넘을 때`) rather than a compound noun (`초과할인`, `초과할부`,
/// `초과한도`, `초과한계`).
fn exceed_adnominal_continuation_ok(rest: &str) -> bool {
    if rest.is_empty()
        || rest.starts_with(char::is_whitespace)
        || rest.chars().next().is_some_and(|c| !is_hangul_syllable(c))
    {
        return true;
    }
    [
        "경우",
        "때문",
        "때",
        "수록",
        "지라도",
        "망정",
        "만큼",
        "뿐",
        "듯",
        "것",
        "수",
        "지",
        "바",
        "날",
        "기간",
        "부분",
        "비율",
        "금액",
        "수량",
        "인원",
    ]
    .iter()
    .any(|form| {
        rest.strip_prefix(form).is_some_and(|tail| {
            tail.is_empty()
                || tail.starts_with(char::is_whitespace)
                || tail.starts_with("까지")
                || tail.starts_with("부터")
                || tail
                    .chars()
                    .next()
                    .is_some_and(|c| !is_hangul_syllable(c) || is_allowed_unit_particle_start(c))
                || (*form == "수" && (tail.starts_with("있") || tail.starts_with("없")))
        })
    })
}

/// Passive `초과되-` inflections (`초과된`, `초과되는`, `초과됨`, `초과되어`, `초과될`) and
/// their contracted forms (`초과돼야`, `초과돼도`, `초과됐을`).
fn is_chogwa_passive_doe(r: &str) -> bool {
    matches!(
        r.chars().next(),
        Some('되' | '된' | '됨' | '될' | '됩' | '돼' | '됐')
    )
}

fn classify_polarity(after: &str) -> BoundPolarity {
    let clause = after.split(['.', ';', ',', '\n']).next().unwrap_or("");
    let t = clause.trim_start();

    if let Some(tail) = t.strip_prefix("미만") {
        // `미만족` is `미`+`만족` (dissatisfaction), not the strict upper bound `미만`;
        // a spaceless hedge after `미만` must end at a word/particle boundary.
        if tail.starts_with('족') || !hedge_tail_boundary_ok(tail) {
            return BoundPolarity::Fixed;
        }
        return BoundPolarity::Upper { strict: true };
    }
    for up_inc in [
        "이하",
        "이내",
        "까지",
        "을 초과할 수 없",
        "를 초과할 수 없",
        "초과할 수 없",
        "을 초과하지 아니",
        "를 초과하지 아니",
        "을 초과하지 않",
        "를 초과하지 않",
        "을 넘을 수 없",
        "를 넘을 수 없",
        "을 넘지 아니",
        "를 넘지 아니",
        "을 넘지 않",
        "를 넘지 않",
        "을 한도로",
        "를 한도로",
        "을 상한으로",
        "를 상한으로",
    ] {
        if let Some(tail) = t.strip_prefix(up_inc) {
            if tail.starts_with('족') || !hedge_tail_boundary_ok(tail) {
                return BoundPolarity::Fixed;
            }
            return BoundPolarity::Upper { strict: false };
        }
    }
    for exceed_prefix in [
        "을 초과하",
        "를 초과하",
        "초과하",
        "을 초과할",
        "를 초과할",
        "초과할",
        "을 초과한",
        "를 초과한",
        "초과한",
        "을 초과했",
        "를 초과했",
        "초과했",
        "을 넘는",
        "를 넘는",
        "을 넘을",
        "를 넘을",
        "넘을",
        "을 넘은",
        "를 넘은",
        "넘은",
        "을 넘었",
        "를 넘었",
        "넘었",
        "을 넘게",
        "를 넘게",
        "넘게",
        "을 넘어",
        "를 넘어",
    ] {
        if let Some(rest) = t.strip_prefix(exceed_prefix) {
            // Adnominal forms can also begin compound nouns (`초과할인`, `초과할부`,
            // `초과한도`), so require a bound-noun/verb continuation unless the form is
            // followed by whitespace or punctuation.
            let form = exceed_prefix
                .strip_prefix("을 ")
                .or_else(|| exceed_prefix.strip_prefix("를 "))
                .unwrap_or(exceed_prefix);
            if matches!(form, "초과할" | "초과한" | "넘을" | "넘은")
                && !exceed_adnominal_continuation_ok(rest)
            {
                continue;
            }
            return if has_exceed_negation(exceed_negation_scope(t)) {
                BoundPolarity::Upper { strict: false }
            } else {
                BoundPolarity::Lower { strict: true }
            };
        }
    }
    if let Some(r) = t.strip_prefix("초과") {
        // `초과` is a strict lower bound when it stands alone (followed by a boundary such as
        // whitespace, `,`, `)`) and also when it takes postpositions (`로`/`의`), copula
        // forms (`인`/`이며`/`이고`/`이나`/`이면`/`이다`/`입니다`/`이므로`/`이거나`/`이라서`/
        // `이지`, or `일` before whitespace/end or `때`/`경우`/`수록`/`지라도`/`망정` such as
        // `초과일 때`, `초과일때`, `초과일경우`, `초과일때까지`, `초과일경우부터`), the nominal
        // form `함`/`함이` or `임` with a particle (`초과임이`/`초과임에도`/`초과임을`,
        // excluding compounds such as `초과임대`), a spaceless hedge (`초과남짓`/`초과안팎`/
        // `초과쯤`/`초과가량`/`초과근처`), passive forms (`초과된`, `초과되는`, `초과됨`, unless
        // negated as in `초과되지 않는`), or the conditional suffix `-시` (`초과시`, `초과시에`,
        // `초과시부터`, excluding compound nouns like `초과시간`/`초과액`).
        // `초과하여`/`초과하는`/`초과하면` are handled by `초과하`, the adnominal forms
        // `초과할`/`초과한`/`넘을`/`넘은` (`초과할 경우`, `초과할 때`, `초과할 수 있다`,
        // `초과한 경우`, `넘을 경우`) and the past/connective forms `초과했-`/`넘었-`/`넘게`
        // by the forms above; adnominal forms require a bound-noun/verb continuation so
        // `초과할인`/`초과할부`/`초과한도` stay fixed values. Negated `초과할 수 없다`/
        // `넘을 수 없다` stay inclusive upper via `has_exceed_negation`, scoped to the
        // exceed clause so a later predicate's negation (`초과할 경우 보고할 수 없다`)
        // does not flip it.
        if is_chogwa_passive_doe(r) {
            return if has_exceed_negation(exceed_negation_scope(t)) {
                BoundPolarity::Upper { strict: false }
            } else {
                BoundPolarity::Lower { strict: true }
            };
        }
        if r.is_empty()
            || r.starts_with(char::is_whitespace)
            || r.starts_with([',', ')'])
            || r.starts_with("로")
            || r.starts_with("인")
            || r.starts_with("의")
            || is_chogwa_copula_i(r)
            || is_chogwa_nominal_ham(r)
            || is_chogwa_nominal_im(r)
            || strip_hedge_suffix(r).is_some()
            || is_chogwa_copula_il(r)
            || is_chogwa_conditional_si(r)
        {
            return BoundPolarity::Lower { strict: true };
        }
    }
    for low_inc in ["이상", "부터", "을 하한으로", "를 하한으로"] {
        if let Some(tail) = t.strip_prefix(low_inc) {
            if tail.starts_with('족') || !hedge_tail_boundary_ok(tail) {
                return BoundPolarity::Fixed;
            }
            return BoundPolarity::Lower { strict: false };
        }
    }
    BoundPolarity::Fixed
}

fn record_bound(
    map: &mut BTreeMap<LimitDimension, ExtractedDimBounds>,
    dim: LimitDimension,
    val: Rational128,
    pol: BoundPolarity,
) {
    let entry = map.entry(dim).or_default();
    match pol {
        BoundPolarity::Upper { strict } => entry.explicit_uppers.push(BoundValue { val, strict }),
        BoundPolarity::Lower { strict } => entry.explicit_lowers.push(BoundValue { val, strict }),
        BoundPolarity::Fixed => entry.fixed_values.push(val),
    }
}

/// True when a quantity match starts inside a longer numeric token (preceded by a digit,
/// `.`, or `,`), e.g. the `5일` tail of a malformed `1.5.5일` or the `34명` tail of
/// `12,34명`; such suffix matches must not be extracted as standalone quantities.
fn has_numeric_prefix(text: &str, start: usize) -> bool {
    start > 0
        && text[..start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_digit() || c == '.' || c == ',')
}

fn extract_all_bounds(
    raw_text: &str,
    is_subordinate: bool,
) -> BTreeMap<LimitDimension, ExtractedDimBounds> {
    static RE_KRW: OnceLock<Regex> = OnceLock::new();
    static RE_RATIO_FRAC: OnceLock<Regex> = OnceLock::new();
    static RE_RATIO_PCT: OnceLock<Regex> = OnceLock::new();
    static RE_YM: OnceLock<Regex> = OnceLock::new();
    static RE_WD: OnceLock<Regex> = OnceLock::new();
    static RE_HM: OnceLock<Regex> = OnceLock::new();
    static RE_CNT: OnceLock<Regex> = OnceLock::new();

    // Arabic quantity tokens are comma-grouped and/or decimal (`1,000`, `1.5`,
    // `1,000.5`) so a grouped/decimal quantity parses as one exact rational instead of
    // its trailing group (`000명`) or fractional tail (`5일` from `1.5일`).
    let re_krw = RE_KRW.get_or_init(|| {
        Regex::new(concat!(
            r"((?:(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?|[일이삼사오육륙칠팔구십]+)",
            r"(?:[억만천백십](?:\s*(?:(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?|[일이삼사오육륙칠팔구십]+))?|[억만천백십])*|",
            r"[억만천백십](?:\s*(?:(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?|[일이삼사오육륙칠팔구십]+|[억만천백십]))*)\s*원",
        ))
        .unwrap()
    });
    let re_frac = RE_RATIO_FRAC.get_or_init(|| {
        Regex::new(r"(\d[\d,]*|[일이삼사오육륙칠팔구십천백만]+)\s*분의\s*(\d+(?:\.\d+)?)").unwrap()
    });
    let re_pct = RE_RATIO_PCT.get_or_init(|| {
        Regex::new(r"(\d{1,3}(?:,\d{3})+(?:\.\d+)?|\d+(?:\.\d+)?)\s*(?:퍼센트|%)").unwrap()
    });
    let re_ym = RE_YM.get_or_init(|| {
        Regex::new(concat!(
            r"(?:((?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?|[일이삼사오육륙칠팔구십]+)\s*년",
            r"(?:\s*((?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?|[일이삼사오육륙칠팔구십]+)\s*개월)?|",
            r"((?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?|[일이삼사오육륙칠팔구십]+)\s*개월)",
        ))
        .unwrap()
    });
    let re_wd = RE_WD.get_or_init(|| {
        Regex::new(r"((?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?)\s*(주일|주|일)").unwrap()
    });
    let re_hm = RE_HM.get_or_init(|| {
        Regex::new(concat!(
            r"(?:((?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?)\s*시간",
            r"(?:\s*((?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?)\s*분)?|",
            r"((?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?)\s*분)",
        ))
        .unwrap()
    });
    let re_cnt = RE_CNT
        .get_or_init(|| Regex::new(r"((?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?)\s*(명|인)").unwrap());

    let masked = mask_non_quantity_spans(raw_text, is_subordinate);
    let mut out: BTreeMap<LimitDimension, ExtractedDimBounds> = BTreeMap::new();

    // 1. Ratios (`A분의 B` and `N%` / `N퍼센트`) — mask `분의` spans afterward so `100분` never leaks into minutes.
    let mut ratio_masked = masked.clone();
    for caps in re_frac.captures_iter(&masked) {
        let m0 = caps.get(0).unwrap();
        if let Some(den) = parse_korean_number(&caps[1]) {
            if let Some((num_scaled, scale)) = parse_decimal_i128(&caps[2]) {
                if let Some(r) = Rational128::new(num_scaled, den * scale) {
                    let after = &masked[m0.end()..];
                    if quantity_tail_rejected(after) {
                        continue;
                    }
                    let pol = classify_polarity(after);
                    record_bound(&mut out, LimitDimension::Ratio, r, pol);
                }
            }
        }
    }
    ratio_masked = re_frac.replace_all(&ratio_masked, " ").into_owned();

    for caps in re_pct.captures_iter(&ratio_masked) {
        let m0 = caps.get(0).unwrap();
        if has_numeric_prefix(&ratio_masked, m0.start()) {
            continue;
        }
        if let Some((num_scaled, scale)) = parse_decimal_i128(&caps[1]) {
            if let Some(r) = Rational128::new(num_scaled, 100 * scale) {
                let after = &ratio_masked[m0.end()..];
                if quantity_tail_rejected(after) {
                    continue;
                }
                let pol = classify_polarity(after);
                record_bound(&mut out, LimitDimension::Ratio, r, pol);
            }
        }
    }

    // 2. Currency (`원`)
    for caps in re_krw.captures_iter(&ratio_masked) {
        let m0 = caps.get(0).unwrap();
        if m0.start() > 0 {
            let prev = ratio_masked[..m0.start()]
                .chars()
                .next_back()
                .unwrap_or(' ');
            // Avoid matching words ending in Hangul syllables like `지원`, `학원`, `민원`, `위원`, `임원`.
            if is_hangul_syllable(prev) {
                continue;
            }
        }
        if has_numeric_prefix(&ratio_masked, m0.start()) {
            continue;
        }
        if let Some(r) = parse_korean_number_rational(&caps[1]) {
            let after = &ratio_masked[m0.end()..];
            if quantity_tail_rejected(after) {
                continue;
            }
            let pol = classify_polarity(after);
            record_bound(&mut out, LimitDimension::CurrencyKrw, r, pol);
        }
    }

    // 3. Duration in months (`년` / `개월`)
    for caps in re_ym.captures_iter(&ratio_masked) {
        let m0 = caps.get(0).unwrap();
        if m0.start() > 0 {
            let prev = ratio_masked[..m0.start()]
                .chars()
                .next_back()
                .unwrap_or(' ');
            if is_hangul_syllable(prev) {
                continue;
            }
        }
        if has_numeric_prefix(&ratio_masked, m0.start()) {
            continue;
        }
        let months = if let Some(y_m) = caps.get(1) {
            let y = parse_quantity_rational(y_m.as_str());
            let m = match caps.get(2) {
                Some(mm) => parse_quantity_rational(mm.as_str()),
                None => Rational128::int(0),
            };
            y.and_then(|y| y.mul_int(12))
                .and_then(|y| m.and_then(|m| y.add(m)))
        } else if let Some(only_m) = caps.get(3) {
            parse_quantity_rational(only_m.as_str())
        } else {
            None
        };
        if let Some(r) = months {
            let after = &ratio_masked[m0.end()..];
            if quantity_tail_rejected(after) {
                continue;
            }
            let pol = classify_polarity(after);
            record_bound(&mut out, LimitDimension::DurationMonths, r, pol);
        }
    }

    // 4. Duration in days (`주일` / `주` / `일`)
    for caps in re_wd.captures_iter(&ratio_masked) {
        let m0 = caps.get(0).unwrap();
        if has_numeric_prefix(&ratio_masked, m0.start()) {
            continue;
        }
        let after = &ratio_masked[m0.end()..];
        // Avoid `1일` inside `1일당` or word fragments while admitting particles and unit suffixes.
        let Some(pol_after) = unit_continuation_tail(after) else {
            continue;
        };
        if let Some(n) = parse_quantity_rational(&caps[1]) {
            let days = if &caps[2] == "일" {
                Some(n)
            } else {
                n.mul_int(7)
            };
            if let Some(r) = days {
                let pol = classify_polarity(pol_after);
                record_bound(&mut out, LimitDimension::DurationDays, r, pol);
            }
        }
    }

    // 5. Duration in minutes (`시간` / `분`)
    for caps in re_hm.captures_iter(&ratio_masked) {
        let m0 = caps.get(0).unwrap();
        if has_numeric_prefix(&ratio_masked, m0.start()) {
            continue;
        }
        let after = &ratio_masked[m0.end()..];
        if after.starts_with('의') || after.starts_with("야") {
            continue;
        }
        let mins = if let Some(h_m) = caps.get(1) {
            let h = parse_quantity_rational(h_m.as_str());
            let m = match caps.get(2) {
                Some(mm) => parse_quantity_rational(mm.as_str()),
                None => Rational128::int(0),
            };
            h.and_then(|h| h.mul_int(60))
                .and_then(|h| m.and_then(|m| h.add(m)))
        } else if let Some(only_m) = caps.get(3) {
            parse_quantity_rational(only_m.as_str())
        } else {
            None
        };
        if let Some(r) = mins {
            if quantity_tail_rejected(after) {
                continue;
            }
            let pol = classify_polarity(after);
            record_bound(&mut out, LimitDimension::DurationMinutes, r, pol);
        }
    }

    // 6. Headcount (`명` / `인`)
    for caps in re_cnt.captures_iter(&ratio_masked) {
        let m0 = caps.get(0).unwrap();
        if has_numeric_prefix(&ratio_masked, m0.start()) {
            continue;
        }
        let after = &ratio_masked[m0.end()..];
        let Some(pol_after) = unit_continuation_tail(after) else {
            continue;
        };
        if let Some(r) = parse_quantity_rational(&caps[1]) {
            let pol = classify_polarity(pol_after);
            record_bound(&mut out, LimitDimension::Count, r, pol);
        }
    }

    out
}

fn is_hangul_syllable(c: char) -> bool {
    ('\u{AC00}'..='\u{D7A3}').contains(&c)
}

/// Copula `이-` forms after `초과` (`초과이다`/`초과입니다`/`초과이므로`/`초과이거나`/
/// `초과이라서`/`초과이지`, plus `이며`/`이고`/`이나`/`이면`), each requiring a word or
/// particle boundary so compounds such as `초과이직` stay rejected.
fn is_chogwa_copula_i(r: &str) -> bool {
    [
        "입니다",
        "이므로",
        "이거나",
        "이라서",
        "이며",
        "이고",
        "이나",
        "이면",
        "이다",
        "이지",
    ]
    .iter()
    .any(|form| {
        r.strip_prefix(form).is_some_and(|tail| {
            tail.is_empty()
                || tail.chars().next().is_some_and(|c| {
                    !is_hangul_syllable(c)
                        || is_allowed_unit_particle_start(c)
                        || matches!(c, '서' | '요' | '써' | '고')
                })
        })
    })
}

/// Nominal `함` after `초과` (`초과함`, `초과함이`, `초과함으로`), requiring a word or
/// particle boundary so compounds such as `초과함수` stay rejected.
fn is_chogwa_nominal_ham(r: &str) -> bool {
    r.strip_prefix('함').is_some_and(is_unit_suffix_boundary)
}

/// Nominal `임` after `초과` (`초과임이`, `초과임에도`, `초과임을`, `초과임으로`),
/// requiring a word or particle boundary so compounds such as `초과임대`/`초과임차`
/// stay rejected.
fn is_chogwa_nominal_im(r: &str) -> bool {
    r.strip_prefix('임').is_some_and(is_unit_suffix_boundary)
}

fn is_chogwa_copula_il(r: &str) -> bool {
    let Some(rest) = r.strip_prefix('일') else {
        return false;
    };
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        return true;
    }
    // Spaceless `일때` / `일경우` (`5명 초과일때`, `5명 초과일경우`), optionally followed by a
    // particle (`일때에는`) or a range postposition (`일때까지`, `일경우부터`), and the
    // concessive/proportional forms `일수록` / `일지라도` / `일망정`. Compound nouns such
    // as `초과일수` remain rejected.
    ["때", "경우", "수록", "지라도", "망정"].iter().any(|cond| {
        rest.strip_prefix(cond).is_some_and(|tail| {
            tail.is_empty()
                || tail.starts_with("까지")
                || tail.starts_with("부터")
                || tail
                    .chars()
                    .next()
                    .is_some_and(|c| !is_hangul_syllable(c) || is_allowed_unit_particle_start(c))
        })
    })
}

fn is_chogwa_conditional_si(r: &str) -> bool {
    let Some(rest) = r.strip_prefix('시') else {
        return false;
    };
    match rest.chars().next() {
        None => true,
        Some(c) if !is_hangul_syllable(c) => true,
        Some('에') => true,
        _ => rest.starts_with("부터"),
    }
}

fn is_allowed_unit_particle_start(c: char) -> bool {
    matches!(
        c,
        '로' | '으' | '을' | '를' | '은' | '는' | '이' | '가' | '도' | '만' | '에' | '의'
    )
}

fn is_unit_suffix_boundary(rest: &str) -> bool {
    // `조차` is the additive particle after the hedge/polarity nominal
    // (`12명쯤조차`, `12명정도조차`, `45일초과임조차`, `45일초과함조차`).
    if rest.starts_with("조차") {
        return true;
    }
    match rest.chars().next() {
        None => true,
        Some(c) if !is_hangul_syllable(c) => true,
        // `과` is the consonant-final connective particle (`초과임과`, `초과함과`,
        // `12명가량과`, `12명안팎과`) and `와` its vowel-final counterpart (`12명정도와`,
        // `12명근처와`, `12명내외와`), so both close the word like `이`/`을`.
        Some(c) => is_allowed_unit_particle_start(c) || c == '인' || c == '과' || c == '와',
    }
}

/// True when `after` (optionally after whitespace) begins with a polarity marker
/// (`미만`/`이하`/`이내`/`이상`/`초과`/`부터`/`까지`) that does not classify as a bound:
/// `미`+`만족` (`미만족`), a hedge compound without a word/particle boundary
/// (`이상쯤계`, `이하가량계`), or a spaced/attached compound noun (`초과임대`,
/// `초과시간`, `초과함수`). Such a quantity is not a bound and must be rejected rather
/// than recorded as a fixed value.
fn is_rejected_polarity_compound(after: &str) -> bool {
    let trimmed = after.trim_start();
    ["미만", "이하", "이내", "이상", "초과", "부터", "까지"]
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
        && classify_polarity(trimmed) == BoundPolarity::Fixed
}

/// True when the continuation after a quantity is not a bound/fixed value at all: a
/// polarity-prefixed compound or unbound hedge (`초과임대`, `미만족`, `이하가량계`,
/// `초과시간`, `초과함수`) or a standalone hedge compound without a word boundary
/// (`가량계로`, `근처계로`, `정도계로`, `쯤계로`) on any unit path (days, counts,
/// minutes, months, currency, ratio).
fn quantity_tail_rejected(after: &str) -> bool {
    is_rejected_polarity_compound(after) || !hedge_tail_boundary_ok(after.trim_start())
}

/// Hedging suffixes attached without a space (`15명쯤`, `15명내외`, `15명내외쯤`,
/// `15명정도`, `15명안팎`, `15명남짓`, `15명정도쯤`, `45일초과가량`, `45일초과근처`):
/// consume `쯤` alone or `내외`/`정도`/`안팎`/`남짓`/`가량`/`근처` with an optional
/// trailing `쯤`, then require a word/particle boundary so unrelated compounds
/// (`15명내외부`, `15명정도계`, `15명안팎부`, `15명남짓계`, `3일분량계`,
/// `45일초과가량계`, `45일초과근처계`, `45일미만가량계`, `45일 이하근처계`) stay rejected.
fn strip_hedge_suffix(rest: &str) -> Option<&str> {
    if let Some(tail) = rest.strip_prefix('쯤') {
        return is_unit_suffix_boundary(tail).then_some(tail);
    }
    for form in ["내외", "정도", "안팎", "남짓", "가량", "근처"] {
        if let Some(tail) = rest.strip_prefix(form) {
            let tail = tail.strip_prefix('쯤').unwrap_or(tail);
            return is_unit_suffix_boundary(tail).then_some(tail);
        }
    }
    None
}

/// True unless `tail` starts with a spaceless hedge
/// (`쯤`/`내외`/`정도`/`안팎`/`남짓`/`가량`/`근처`) that does not end at a word/particle
/// boundary (e.g. `쯤계`, `정도계`, `남짓계`, `가량계`, `근처계`).
fn hedge_tail_boundary_ok(tail: &str) -> bool {
    let tail = tail.trim_start();
    let hedge_start = tail.starts_with('쯤')
        || ["내외", "정도", "안팎", "남짓", "가량", "근처"]
            .iter()
            .any(|form| tail.starts_with(form));
    !hedge_start || strip_hedge_suffix(tail).is_some()
}

fn unit_continuation_tail(after: &str) -> Option<&str> {
    // A polarity marker followed by `족` (`미만족` = `미`+`만족`), by a hedge compound
    // without a boundary (`이상쯤계`, `초과남짓계`), or by a compound noun on the spaced
    // path (`45일 초과임대`/`초과시간`/`초과함수`) is not a bound at all; reject the
    // quantity instead of recording it as a fixed value.
    if is_rejected_polarity_compound(after) {
        return None;
    }
    let trimmed = after.trim_start();
    if trimmed.len() != after.len() {
        // Spaced continuation: a standalone hedge must still end at a word/particle
        // boundary (`12명 가량으로` is a fixed value, while `12명 가량계로`,
        // `12명 근처계로`, `12명 정도계로` are compounds and rejected).
        if !hedge_tail_boundary_ok(trimmed) {
            return None;
        }
        return Some(after);
    }
    let Some(first) = after.chars().next() else {
        return Some(after);
    };
    if !is_hangul_syllable(first) {
        return Some(after);
    }
    // Particles allowed right after `일`/`주`/`주일`/`명`/`인`: `로`, `으로`, `을`, `를`, `은`,
    // `는`, `이` (also covering spaceless `이하`/`이상`/`이내`), `가`, `도`, `만`, `에`, `의`.
    if is_allowed_unit_particle_start(first) {
        // A standalone `가량` hedge begins with the nominative particle `가`; require the
        // hedge word boundary (`12명가량으로` admitted as a fixed value, `12명가량계로`
        // rejected) so the `가` particle path cannot bypass `hedge_tail_boundary_ok`.
        if first == '가' && after.starts_with("가량") {
            return strip_hedge_suffix(after);
        }
        return Some(after);
    }
    // Attached compound unit suffixes return the remaining tail so downstream polarity
    // markers (`2인용 이하`, `3일분 이하`) still classify cleanly while unrelated Hangul words
    // (`3일용역`, `3일분할`, `15명내부`, `15명내`, `10명짜`) are rejected.
    match first {
        '초' if after.starts_with("초과") => {
            // Spaceless unit+`초과` (`45일초과시`) forwards to polarity classification when the
            // attached `초과` carries a bound marker; compound nouns (`45일초과시간`) stay rejected.
            (classify_polarity(after) != BoundPolarity::Fixed).then_some(after)
        }
        '간' | '째' | '씩' => Some(&after[first.len_utf8()..]),
        '용' | '분' => {
            let rest = &after[first.len_utf8()..];
            if is_unit_suffix_boundary(rest) {
                return Some(rest);
            }
            // Quantity compounds `분량` (`3일분량`) and `용량` (`2인용량`) keep the same unit,
            // including spaceless hedging suffixes (`3일분량쯤`, `2인용량내외쯤`).
            let rest = rest.strip_prefix('량')?;
            if is_unit_suffix_boundary(rest) {
                return Some(rest);
            }
            strip_hedge_suffix(rest)
        }
        '짜' => {
            let rest = after.strip_prefix("짜리")?;
            is_unit_suffix_boundary(rest).then_some(rest)
        }
        // Spaceless polarity suffixes (`45일미만으로`, `45일부터로`, `45일까지로`,
        // `15명미만`/`부터`/`까지`), optionally followed by a spaceless hedge
        // (`10명미만쯤`, `10명미만정도`, `45일부터쯤`), forward to polarity
        // classification, requiring a word/particle boundary after the suffix/hedge.
        '미' | '부' | '까' => ["미만", "부터", "까지"]
            .iter()
            .any(|form| {
                after.strip_prefix(form).is_some_and(|tail| {
                    is_unit_suffix_boundary(tail)
                        || tail.starts_with('일')
                        || strip_hedge_suffix(tail).is_some()
                })
            })
            .then_some(after),
        // Spaceless hedging suffixes: `15명쯤`, `15명내외`, `15명내외쯤`, `15명정도`,
        // `15명안팎`, `15명남짓`, `15명정도쯤`, `12명근처로`, `46일근처로`.
        '쯤' | '내' | '정' | '안' | '남' | '근' => strip_hedge_suffix(after),
        _ => None,
    }
}

fn parse_decimal_i128(s: &str) -> Option<(i128, i128)> {
    let cleaned: String = s.trim().chars().filter(|c| *c != ',').collect();
    let trimmed = cleaned.as_str();
    if let Some((int_part, frac_part)) = trimmed.split_once('.') {
        if frac_part.is_empty() || frac_part.len() > 9 {
            return None;
        }
        let scale = 10_i128.checked_pow(frac_part.len() as u32)?;
        let i: i128 = int_part.parse().ok()?;
        let f: i128 = frac_part.parse().ok()?;
        Some((i.checked_mul(scale)?.checked_add(f)?, scale))
    } else {
        Some((trimmed.parse::<i128>().ok()?, 1))
    }
}

fn is_subordinate_pair(parent: &AstUnit, sub: &AstUnit, via_delegation: bool) -> bool {
    if logical_coord_key(&parent.coord) == logical_coord_key(&sub.coord) {
        return false;
    }
    if sub.envelope.hierarchy_level > parent.envelope.hierarchy_level {
        return true;
    }
    if parent.coord.0.corpus == CorpusKind::Law
        && matches!(
            sub.coord.0.corpus,
            CorpusKind::AdminRule | CorpusKind::LocalOrdinance
        )
    {
        return true;
    }
    // When explicitly linked via a `DelegationEdge { from: parent, to: Some(sub) }`,
    // treat `sub` as subordinate unless `sub` actually has a strictly higher hierarchy
    // rank (smaller `hierarchy_level` number) than `parent`.
    via_delegation && sub.envelope.hierarchy_level >= parent.envelope.hierarchy_level
}

fn violates_upper_bound(sub: BoundValue, par_upper: BoundValue) -> bool {
    match sub.val.cmp(&par_upper.val) {
        Ordering::Greater => true,
        Ordering::Equal => par_upper.strict && !sub.strict,
        Ordering::Less => false,
    }
}

fn violates_lower_bound_empty_intersection(sub_upper: BoundValue, par_lower: BoundValue) -> bool {
    match sub_upper.val.cmp(&par_lower.val) {
        Ordering::Less => true,
        Ordering::Equal => par_lower.strict || sub_upper.strict,
        Ordering::Greater => false,
    }
}

fn violates_lower_bound(sub: BoundValue, par_lower: BoundValue) -> bool {
    match sub.val.cmp(&par_lower.val) {
        Ordering::Less => true,
        Ordering::Equal => par_lower.strict && !sub.strict,
        Ordering::Greater => false,
    }
}

fn violates_upper_bound_empty_intersection(sub_lower: BoundValue, par_upper: BoundValue) -> bool {
    match sub_lower.val.cmp(&par_upper.val) {
        Ordering::Greater => true,
        Ordering::Equal => par_upper.strict || sub_lower.strict,
        Ordering::Less => false,
    }
}

fn evaluate_m3_limit_inversions(
    projection: &AsOfProjection,
    citations: &[CitationEdge],
    delegations: &[DelegationEdge],
    out: &mut Vec<FindingRecord>,
) {
    // Collect candidate `(parent_unit, sub_unit)` pairs deterministically.
    let mut pairs: Vec<(&AstUnit, &AstUnit)> = Vec::new();

    for edge in delegations {
        let Some(sub_target) = &edge.to else {
            continue;
        };
        let parents = collect_matching_units(projection, &edge.from);
        let subs = collect_matching_units(projection, sub_target);
        for p in &parents {
            for s in &subs {
                if is_subordinate_pair(p, s, true) {
                    pairs.push((p, s));
                }
            }
        }
    }

    for edge in citations {
        let sub_units = resolve_active_callers(projection, &edge.from, &edge.raw_ref);
        if sub_units.is_empty() {
            continue;
        }
        let Some(parent_target) = &edge.to else {
            continue;
        };
        let parents = collect_matching_units(projection, parent_target);
        for p in &parents {
            for sub_unit in &sub_units {
                if is_subordinate_pair(p, sub_unit, false) {
                    pairs.push((p, sub_unit));
                }
            }
        }
    }

    let mut seen: BTreeSet<(OrdUnitCoord, OrdUnitCoord, LimitDimension)> = BTreeSet::new();

    for (parent, sub) in pairs {
        let parent_bounds = extract_all_bounds(&parent.text, false);
        if parent_bounds.is_empty() {
            continue;
        }
        let sub_bounds = extract_all_bounds(&sub.text, true);
        if sub_bounds.is_empty() {
            continue;
        }

        for (dim, p_dim) in &parent_bounds {
            let Some(s_dim) = sub_bounds.get(dim) else {
                continue;
            };
            let dedup_key = (
                OrdUnitCoord(sub.coord.clone()),
                OrdUnitCoord(parent.coord.clone()),
                *dim,
            );
            if seen.contains(&dedup_key) {
                continue;
            }

            let mut detail: Option<String> = None;

            if let Some(p_up) = p_dim.permissive_parent_upper() {
                let p_op = if p_up.strict { "<" } else { "<=" };
                if let Some(s_up) = s_dim.subordinate_max_upper() {
                    if violates_upper_bound(s_up, p_up) {
                        detail = Some(format!(
                            "subordinate value {} exceeds statutory ceiling {} {}",
                            s_up.val.display_with_dim(*dim),
                            p_op,
                            p_up.val.display_with_dim(*dim)
                        ));
                    }
                }
                if detail.is_none() {
                    if let Some(s_low) = s_dim.subordinate_min_lower() {
                        if violates_upper_bound_empty_intersection(s_low, p_up) {
                            detail = Some(format!(
                                "subordinate lower bound {} exceeds statutory ceiling {} {}",
                                s_low.val.display_with_dim(*dim),
                                p_op,
                                p_up.val.display_with_dim(*dim)
                            ));
                        }
                    }
                }
            }

            if detail.is_none() {
                if let Some(p_low) = p_dim.permissive_parent_lower() {
                    let p_op = if p_low.strict { ">" } else { ">=" };
                    if let Some(s_low) = s_dim.subordinate_min_lower() {
                        if violates_lower_bound(s_low, p_low) {
                            detail = Some(format!(
                                "subordinate value {} falls below statutory floor {} {}",
                                s_low.val.display_with_dim(*dim),
                                p_op,
                                p_low.val.display_with_dim(*dim)
                            ));
                        }
                    }
                    if detail.is_none() {
                        if let Some(s_up) = s_dim.subordinate_max_upper() {
                            if violates_lower_bound_empty_intersection(s_up, p_low) {
                                detail = Some(format!(
                                    "subordinate upper bound {} falls below statutory floor {} {}",
                                    s_up.val.display_with_dim(*dim),
                                    p_op,
                                    p_low.val.display_with_dim(*dim)
                                ));
                            }
                        }
                    }
                }
            }

            if let Some(reason) = detail {
                seen.insert(dedup_key);
                out.push(make_finding(
                    RULE_M3_LIMIT_INVERSION,
                    FindingGrade::A,
                    sub.coord.clone(),
                    vec![parent.coord.clone()],
                    format!(
                        "[{}] Limit inversion in {} against {} as of {}: {}",
                        dim.tag(),
                        canonical_display_coord(&sub.coord),
                        canonical_display_coord(&parent.coord),
                        projection.as_of,
                        reason
                    ),
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use klaw_spec::{AmbiguityKind, Lifecycle, RecordId, ScopeEnvelope, ValidWindow};

    fn date(s: &str) -> CalendarDate {
        CalendarDate::parse(s).unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    fn mk_unit(
        corpus: CorpusKind,
        level: u8,
        raw_id: &str,
        mst: &str,
        eff: &str,
        art: &str,
        para: Option<u32>,
        text: &str,
        lifecycle: Lifecycle,
        from: &str,
        to: Option<&str>,
    ) -> AstUnit {
        AstUnit {
            coord: UnitCoord(
                DocUid {
                    corpus,
                    raw_id: raw_id.to_string(),
                    mst: mst.to_string(),
                    eff_date: date(eff),
                },
                art.to_string(),
                para,
                None,
                None,
            ),
            heading: Some(art.to_string()),
            text: text.to_string(),
            envelope: ScopeEnvelope {
                lifecycle,
                doc_role: DocRole::PrimaryNorm,
                hierarchy_level: level,
                norm_semantic_enabled: true,
                is_context_skeleton: false,
                valid_window: ValidWindow {
                    from: date(from),
                    to: to.map(date),
                },
            },
        }
    }

    fn mk_citation(from: UnitCoord, to: UnitCoord, raw_ref: &str) -> CitationEdge {
        CitationEdge {
            id: RecordId::from_bytes(format!("{from:?}->{to:?}:{raw_ref}").as_bytes()),
            from,
            to: Some(to),
            raw_ref: raw_ref.to_string(),
            ambiguity: AmbiguityKind::Unambiguous,
        }
    }

    fn mk_delegation(
        from: UnitCoord,
        to: Option<UnitCoord>,
        to_kind: DelegationTargetKind,
        raw_phrase: &str,
    ) -> DelegationEdge {
        DelegationEdge {
            id: RecordId::from_bytes(
                format!("{from:?}->{to:?}:{to_kind:?}:{raw_phrase}").as_bytes(),
            ),
            from,
            to,
            to_kind,
            raw_phrase: raw_phrase.to_string(),
        }
    }

    #[test]
    fn inv03_empty_corpus_fails_closed() {
        let err = analyze_as_of_impact(&[], &[], &[], None, date("2027-07-01")).unwrap_err();
        assert_eq!(err, AsOfError::EmptyInput(date("2027-07-01")));
    }

    #[test]
    fn inv10_three_timepoint_lifecycle_orphan_citation_delegation_gap_and_limit_inversion() {
        // Current parent Act (eff 2025-01-01):
        // - 제10조: cited by decree 제5조
        // - 제20조: delegates to Presidential Decree (decree 제8조)
        // - 제30조: fine cap <= 1천만원 (decree 제15조 imposes 800만원)
        let cur_law_10 = mk_unit(
            CorpusKind::Law,
            1,
            "EFLAW_CURRENT_100001_111",
            "111",
            "2025-01-01",
            "제10조",
            None,
            "제10조 등록 요건을 규정한다.",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let cur_law_20 = mk_unit(
            CorpusKind::Law,
            1,
            "EFLAW_CURRENT_100001_111",
            "111",
            "2025-01-01",
            "제20조",
            None,
            "제20조 세부 기준은 대통령령으로 정한다.",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let cur_law_30 = mk_unit(
            CorpusKind::Law,
            1,
            "EFLAW_CURRENT_100001_111",
            "111",
            "2025-01-01",
            "제30조",
            None,
            "제30조 위반 시 1천만원 이하의 과태료를 부과하며 부과기준은 대통령령으로 정한다.",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );

        // Upcoming parent Act (eff 2027-07-01):
        // - 제10조 repealed (omitted in full upcoming rewrite + explicit 제11조 added)
        // - 제20조 re-targeted to direct committee decision (Presidential Decree delegation removed)
        // - 제30조 fine cap lowered to 500만원 이하
        let up_law_11 = mk_unit(
            CorpusKind::Law,
            1,
            "EFLAW_UPCOMING_100001_222",
            "222",
            "2027-07-01",
            "제11조",
            None,
            "제11조 통합 등록 요건을 규정한다.",
            Lifecycle::Future,
            "2027-07-01",
            None,
        );
        let up_law_20 = mk_unit(
            CorpusKind::Law,
            1,
            "EFLAW_UPCOMING_100001_222",
            "222",
            "2027-07-01",
            "제20조",
            None,
            "제20조 세부 기준은 위원회가 직접 심의하여 확정한다.",
            Lifecycle::Future,
            "2027-07-01",
            None,
        );
        let up_law_30 = mk_unit(
            CorpusKind::Law,
            1,
            "EFLAW_UPCOMING_100001_222",
            "222",
            "2027-07-01",
            "제30조",
            None,
            "제30조 위반 시 500만원 이하의 과태료를 부과하며 부과기준은 대통령령으로 정한다.",
            Lifecycle::Future,
            "2027-07-01",
            None,
        );

        // Current Presidential Decree (eff 2025-03-01):
        let cur_dec_5 = mk_unit(
            CorpusKind::Law,
            2,
            "EFLAW_CURRENT_200001_333",
            "333",
            "2025-03-01",
            "제5조",
            None,
            "제5조 법 제10조에 따라 신청서를 제출하여야 한다.",
            Lifecycle::Live,
            "2025-03-01",
            None,
        );
        let cur_dec_8 = mk_unit(
            CorpusKind::Law,
            2,
            "EFLAW_CURRENT_200001_333",
            "333",
            "2025-03-01",
            "제8조",
            None,
            "제8조 법 제20조에 따른 세부 기준을 정한다.",
            Lifecycle::Live,
            "2025-03-01",
            None,
        );
        let cur_dec_15 = mk_unit(
            CorpusKind::Law,
            2,
            "EFLAW_CURRENT_200001_333",
            "333",
            "2025-03-01",
            "제15조",
            None,
            "제15조 법 제30조에 따른 과태료는 800만원으로 한다.",
            Lifecycle::Live,
            "2025-03-01",
            None,
        );

        // Coordinated upcoming Presidential Decree fix (eff 2027-10-01):
        // - 제5조 updated to cite 제11조
        // - 제8조 repealed (omitted in full snapshot MST 444)
        // - 제15조 fine lowered to 500만원
        let up_dec_5 = mk_unit(
            CorpusKind::Law,
            2,
            "EFLAW_UPCOMING_200001_444",
            "444",
            "2027-10-01",
            "제5조",
            None,
            "제5조 법 제11조에 따라 신청서를 제출하여야 한다.",
            Lifecycle::Future,
            "2027-10-01",
            None,
        );
        let up_dec_15 = mk_unit(
            CorpusKind::Law,
            2,
            "EFLAW_UPCOMING_200001_444",
            "444",
            "2027-10-01",
            "제15조",
            None,
            "제15조 법 제30조에 따른 과태료는 500만원으로 한다.",
            Lifecycle::Future,
            "2027-10-01",
            None,
        );

        let corpus = vec![
            cur_law_10.clone(),
            cur_law_20.clone(),
            cur_law_30.clone(),
            up_law_11.clone(),
            up_law_20.clone(),
            up_law_30.clone(),
            cur_dec_5.clone(),
            cur_dec_8.clone(),
            cur_dec_15.clone(),
            up_dec_5.clone(),
            up_dec_15.clone(),
        ];
        let citations = vec![
            mk_citation(cur_dec_5.coord.clone(), cur_law_10.coord.clone(), "제10조"),
            mk_citation(cur_dec_15.coord.clone(), cur_law_30.coord.clone(), "제30조"),
            mk_citation(up_dec_5.coord.clone(), up_law_11.coord.clone(), "제11조"),
        ];
        let delegations = vec![
            mk_delegation(
                cur_law_20.coord.clone(),
                Some(cur_dec_8.coord.clone()),
                DelegationTargetKind::PresidentialDecree,
                "대통령령으로 정한다",
            ),
            mk_delegation(
                cur_law_30.coord.clone(),
                Some(cur_dec_15.coord.clone()),
                DelegationTargetKind::PresidentialDecree,
                "대통령령으로 정한다",
            ),
        ];

        // 1) t0 = 2026-06-01 (negative control: current snapshot is completely consistent).
        let rep_t0 =
            analyze_as_of_impact(&corpus, &citations, &delegations, None, date("2026-06-01"))
                .unwrap();
        assert!(
            rep_t0.target_findings.is_empty(),
            "t0 must have 0 findings, got: {:?}",
            rep_t0.target_findings
        );

        // 2) t1 = 2027-07-01 vs baseline t0 (positive control: all 3 M3 defects appear).
        let rep_t1 = analyze_as_of_impact(
            &corpus,
            &citations,
            &delegations,
            Some(date("2026-06-01")),
            date("2027-07-01"),
        )
        .unwrap();
        assert!(rep_t1.baseline_findings.is_empty());
        assert_eq!(
            rep_t1.target_findings.len(),
            3,
            "{:?}",
            rep_t1.target_findings
        );
        assert_eq!(rep_t1.newly_introduced.len(), 3);
        assert!(rep_t1.resolved.is_empty());

        let rules_t1: Vec<&str> = rep_t1
            .newly_introduced
            .iter()
            .map(|f| f.rule_id.as_str())
            .collect();
        assert_eq!(
            rules_t1,
            vec![
                RULE_M3_DELEGATION_GAP,
                RULE_M3_LIMIT_INVERSION,
                RULE_M3_ORPHAN_CITATION,
            ]
        );

        // INV-04 / INV-06: reversed corpus + reversed edges yield byte-identical JSON.
        let mut rev_corpus = corpus.clone();
        rev_corpus.reverse();
        let mut rev_cit = citations.clone();
        rev_cit.reverse();
        let mut rev_del = delegations.clone();
        rev_del.reverse();
        let rep_t1_rev = analyze_as_of_impact(
            &rev_corpus,
            &rev_cit,
            &rev_del,
            Some(date("2026-06-01")),
            date("2027-07-01"),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_vec(&rep_t1).unwrap(),
            serde_json::to_vec(&rep_t1_rev).unwrap(),
            "INV-04/06: M3 report must be byte-identical regardless of input order"
        );

        // 3) t2 = 2027-10-01 vs baseline t1 (negative control: upcoming decree resolves all 3).
        let rep_t2 = analyze_as_of_impact(
            &corpus,
            &citations,
            &delegations,
            Some(date("2027-07-01")),
            date("2027-10-01"),
        )
        .unwrap();
        assert!(
            rep_t2.target_findings.is_empty(),
            "t2 coordinated decree update must resolve all findings, got: {:?}",
            rep_t2.target_findings
        );
        assert!(rep_t2.newly_introduced.is_empty());
        assert_eq!(rep_t2.resolved.len(), 3);
    }

    #[test]
    fn inv10_paragraph_granularity_and_deletion_stub_orphan_citations() {
        // Positive control: 제10조 제2항 is deleted (`② 삭제 <2027. 1. 1.>`) while 제10조 제1항
        // remains live. A citation to 제10조 제2항 MUST trigger M3-ORPHAN-CITATION, whereas
        // a citation to 제10조 제1항 (and article-level 제10조) stays valid.
        let p1 = mk_unit(
            CorpusKind::Law,
            1,
            "LAW-P",
            "1",
            "2027-01-01",
            "제10조",
            Some(1),
            "① 살아 있는 제1항이다.",
            Lifecycle::Live,
            "2027-01-01",
            None,
        );
        let p2_stub = mk_unit(
            CorpusKind::Law,
            1,
            "LAW-P",
            "1",
            "2027-01-01",
            "제10조",
            Some(2),
            "② 삭제 <2027. 1. 1.>",
            Lifecycle::Live,
            "2027-01-01",
            None,
        );
        let sub_citing_p2 = mk_unit(
            CorpusKind::LocalOrdinance,
            5,
            "ORD-1",
            "1",
            "2026-01-01",
            "제3조",
            None,
            "법 제10조제2항에 따라 조례로 정한다.",
            Lifecycle::Live,
            "2026-01-01",
            None,
        );
        let sub_citing_p1 = mk_unit(
            CorpusKind::LocalOrdinance,
            5,
            "ORD-1",
            "1",
            "2026-01-01",
            "제4조",
            None,
            "법 제10조제1항에 따라 조례로 정한다.",
            Lifecycle::Live,
            "2026-01-01",
            None,
        );

        let corpus = vec![
            p1.clone(),
            p2_stub.clone(),
            sub_citing_p2.clone(),
            sub_citing_p1.clone(),
        ];
        let citations = vec![
            mk_citation(
                sub_citing_p2.coord.clone(),
                p2_stub.coord.clone(),
                "제10조제2항",
            ),
            mk_citation(sub_citing_p1.coord.clone(), p1.coord.clone(), "제10조제1항"),
        ];

        let rep = analyze_as_of_impact(&corpus, &citations, &[], None, date("2027-06-01")).unwrap();
        assert_eq!(rep.target_findings.len(), 1, "{:?}", rep.target_findings);
        assert_eq!(rep.target_findings[0].rule_id, RULE_M3_ORPHAN_CITATION);
        assert_eq!(rep.target_findings[0].primary_coord, sub_citing_p2.coord);
    }

    #[test]
    fn inv10_delegation_gap_kind_retarget_negated_clause_unfulfilled_and_addendum_savings() {
        // 1) Kind re-target (`대통령령` -> `부령`) while Presidential Decree stays live => M3-DELEGATION-GAP,
        //    whereas re-wording (`대통령령으로 정한다` -> `대통령령이 정하는 바에 따른다`) => 0 findings.
        let law_retarget = mk_unit(
            CorpusKind::Law,
            1,
            "LAW-D",
            "2",
            "2027-01-01",
            "제20조",
            None,
            "필요한 사항은 부령으로 정한다.",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let law_reword = mk_unit(
            CorpusKind::Law,
            1,
            "LAW-D",
            "2",
            "2027-01-01",
            "제21조",
            None,
            "필요한 사항은 대통령령이 정하는 바에 따른다.",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let law_negated = mk_unit(
            CorpusKind::Law,
            1,
            "LAW-D",
            "2",
            "2027-01-01",
            "제22조",
            None,
            "필요한 사항은 조례로 정할 수 없다.",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let law_unfulfilled = mk_unit(
            CorpusKind::Law,
            1,
            "LAW-D",
            "2",
            "2027-01-01",
            "제23조",
            None,
            "신설 등록 기준은 대통령령으로 정한다.",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let dec_20 = mk_unit(
            CorpusKind::Law,
            2,
            "DEC-D",
            "1",
            "2025-01-01",
            "제5조",
            None,
            "시행령 제5조 세부사항이다.",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let dec_21 = mk_unit(
            CorpusKind::Law,
            2,
            "DEC-D",
            "1",
            "2025-01-01",
            "제6조",
            None,
            "시행령 제6조 세부사항이다.",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let ord_22 = mk_unit(
            CorpusKind::LocalOrdinance,
            5,
            "ORD-D",
            "1",
            "2025-01-01",
            "제3조",
            None,
            "조례 제3조 세부사항이다.",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let dec_23_delayed = mk_unit(
            CorpusKind::Law,
            2,
            "DEC-D",
            "2",
            "2027-09-01",
            "제9조",
            None,
            "신설 등록 기준 시행령 조항이다.",
            Lifecycle::Future,
            "2027-09-01",
            None,
        );

        let delegations = vec![
            mk_delegation(
                law_retarget.coord.clone(),
                Some(dec_20.coord.clone()),
                DelegationTargetKind::PresidentialDecree,
                "대통령령으로 정한다",
            ),
            mk_delegation(
                law_reword.coord.clone(),
                Some(dec_21.coord.clone()),
                DelegationTargetKind::PresidentialDecree,
                "대통령령으로 정한다",
            ),
            mk_delegation(
                law_negated.coord.clone(),
                Some(ord_22.coord.clone()),
                DelegationTargetKind::LocalOrdinance,
                "조례로 정한다",
            ),
            mk_delegation(
                law_unfulfilled.coord.clone(),
                Some(dec_23_delayed.coord.clone()),
                DelegationTargetKind::PresidentialDecree,
                "대통령령으로 정한다",
            ),
        ];

        let base_units = vec![
            law_retarget.clone(),
            law_reword.clone(),
            law_negated.clone(),
            law_unfulfilled.clone(),
            dec_20.clone(),
            dec_21.clone(),
            ord_22.clone(),
            dec_23_delayed.clone(),
        ];

        // On 2027-03-01: retarget (dec_20), negated (ord_22), and delayed target (law_unfulfilled) all fire;
        // reworded (dec_21) does NOT fire.
        let rep =
            analyze_as_of_impact(&base_units, &[], &delegations, None, date("2027-03-01")).unwrap();
        let primaries: Vec<UnitCoord> = rep
            .target_findings
            .iter()
            .map(|f| f.primary_coord.clone())
            .collect();
        assert_eq!(rep.target_findings.len(), 3, "{:?}", rep.target_findings);
        assert!(primaries.contains(&dec_20.coord));
        assert!(primaries.contains(&ord_22.coord));
        assert!(primaries.contains(&law_unfulfilled.coord));
        assert!(!primaries.contains(&dec_21.coord));

        // 2) Transitional `부칙` savings clause negative control vs termination counter-control:
        let mut with_savings = base_units.clone();
        with_savings.push(mk_unit(
            CorpusKind::Law,
            1,
            "LAW-D",
            "2",
            "2027-01-01",
            "부칙 제2조",
            None,
            "제2조(경과조치) 이 법 시행 당시 종전의 제20조에 따른 대통령령은 부령이 제정될 때까지 효력을 가진다.",
            Lifecycle::Future,
            "2027-01-01",
            None,
        ));
        let rep_saved = analyze_as_of_impact(
            &with_savings,
            &[],
            &delegations[..1],
            None,
            date("2027-03-01"),
        )
        .unwrap();
        assert!(
            rep_saved.target_findings.is_empty(),
            "transitional savings addendum must suppress M3-DELEGATION-GAP: {:?}",
            rep_saved.target_findings
        );

        let mut with_termination = base_units.clone();
        with_termination.push(mk_unit(
            CorpusKind::Law,
            1,
            "LAW-D",
            "2",
            "2027-01-01",
            "부칙 제2조",
            None,
            "제2조(경과조치) 이 법 시행 당시 종전의 제20조에 따른 대통령령은 효력을 잃는다.",
            Lifecycle::Future,
            "2027-01-01",
            None,
        ));
        let rep_term = analyze_as_of_impact(
            &with_termination,
            &[],
            &delegations[..1],
            None,
            date("2027-03-01"),
        )
        .unwrap();
        assert_eq!(
            rep_term.target_findings.len(),
            1,
            "termination addendum must NOT suppress M3-DELEGATION-GAP"
        );
    }

    #[test]
    fn inv10_limit_inversion_strict_vs_inclusive_dimensions_and_date_ratio_guards() {
        let check_pair = |parent_txt: &str, sub_txt: &str| -> Vec<FindingRecord> {
            let p = mk_unit(
                CorpusKind::Law,
                1,
                "LAW-L",
                "1",
                "2027-01-01",
                "제10조",
                None,
                parent_txt,
                Lifecycle::Future,
                "2027-01-01",
                None,
            );
            let s = mk_unit(
                CorpusKind::Law,
                2,
                "DEC-L",
                "1",
                "2025-01-01",
                "제5조",
                None,
                sub_txt,
                Lifecycle::Live,
                "2025-01-01",
                None,
            );
            let cit = [mk_citation(s.coord.clone(), p.coord.clone(), "제10조")];
            analyze_as_of_impact(&[p, s], &cit, &[], None, date("2027-06-01"))
                .unwrap()
                .target_findings
        };

        // 1) Inclusive vs strict upper bound (`이하` / `초과할 수 없다` vs `미만`):
        assert!(check_pair(
            "과태료는 오백만원 이하로 한다.",
            "과태료는 500만원으로 한다."
        )
        .is_empty());
        assert!(check_pair(
            "과태료는 500만원을 초과하여 부과할 수 없다.",
            "과태료는 500만원으로 한다."
        )
        .is_empty());
        assert_eq!(
            check_pair(
                "과태료는 500만원 미만으로 한다.",
                "과태료는 500만원으로 한다."
            )
            .len(),
            1
        );
        assert_eq!(
            check_pair(
                "과태료는 500만원 미만으로 한다.",
                "과태료는 500만원 이하로 한다."
            )
            .len(),
            1
        );
        assert!(check_pair(
            "과태료는 500만원 미만으로 한다.",
            "과태료는 500만원 미만으로 한다."
        )
        .is_empty());

        // 2) Multi-tier parent cap + parenthetical quote in subordinate text (negative controls):
        assert!(check_pair(
            "제1호의 경우 1천만원 이하, 제2호의 경우 300만원 이하의 과태료를 부과한다.",
            "과태료는 800만원으로 한다."
        )
        .is_empty());
        assert!(check_pair(
            "과태료는 500만원 미만으로 한다.",
            "법 제10조(500만원 미만)에 따른 과태료는 300만원으로 한다."
        )
        .is_empty());

        // 3) Lower bound (`이상` vs `초과`) & cross-unit months (`년` vs `개월`) + date mask guard:
        assert_eq!(
            check_pair(
                "보존기간은 2년 이상으로 한다.",
                "보존기간은 1년 6개월로 한다."
            )
            .len(),
            1
        );
        assert!(check_pair(
            "보존기간은 2년 이상으로 한다.",
            "2099년 12월 31일까지 보존기간은 24개월로 한다."
        )
        .is_empty());
        assert!(check_pair(
            "유효기간은 1년 이하로 한다.",
            "2099년 12월 31일까지 유효기간은 12개월로 한다."
        )
        .is_empty());
        assert_eq!(
            check_pair(
                "보존기간은 5년을 초과하는 기간으로 정한다.",
                "보존기간은 5년으로 한다."
            )
            .len(),
            1
        );
        assert_eq!(
            check_pair(
                "보존기간은 5년을 초과하는 기간으로 정한다.",
                "보존기간은 5년 이상으로 한다."
            )
            .len(),
            1
        );
        assert!(check_pair(
            "보존기간은 5년을 초과하는 기간으로 정한다.",
            "보존기간은 5년을 초과하는 기간으로 한다."
        )
        .is_empty());

        // 4) Ratio (`100분의 20` vs `25퍼센트` / `20%`) & `분의` non-collision with `분` (minutes):
        assert_eq!(
            check_pair(
                "감경 비율은 100분의 20 이하로 한다.",
                "감경 비율은 25퍼센트로 한다."
            )
            .len(),
            1
        );
        assert!(check_pair(
            "감경 비율은 100분의 20 이하로 한다.",
            "감경 비율은 20%로 한다."
        )
        .is_empty());
        assert!(check_pair(
            "처리 시간은 30분 이내로 한다.",
            "수수료의 100분의 50을 감경하며 처리 시간은 20분으로 한다."
        )
        .is_empty());

        // 5) Empty-intersection interval bounds (`sub_lower > par_upper` and `sub_upper < par_lower`):
        assert_eq!(
            check_pair(
                "수수료는 50만원 이하로 한다.",
                "수수료는 60만원 이상으로 한다."
            )
            .len(),
            1
        );
        assert!(check_pair(
            "수수료는 50만원 이하로 한다.",
            "수수료는 10만원 이상으로 한다."
        )
        .is_empty());
        assert_eq!(
            check_pair(
                "위원은 10명 이상으로 구성한다.",
                "위원은 7명 이내로 구성한다."
            )
            .len(),
            1
        );
        assert!(check_pair(
            "위원은 10명 이상으로 구성한다.",
            "위원은 15명 이내로 구성한다."
        )
        .is_empty());
    }

    #[test]
    fn inv10_end_to_end_klaw_xml_eflaw_current_and_upcoming_mst_rotation_stability() {
        let parse_eflaw = |tag: &str, doc: &str, stem: &str, xml: &str| -> (DocUid, Vec<AstUnit>) {
            let dir =
                std::env::temp_dir().join(format!("klaw-impact-m3-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(format!("{stem}.xml"));
            std::fs::write(&path, xml).unwrap();
            let law = klaw_xml::parse_doc_xml(path.to_str().unwrap(), doc)
                .unwrap()
                .expect("eflaw XML must parse");
            let ast = klaw_xml::ast_v1::law_to_ast_v1(&law, None).expect("AST v1 conversion");
            let _ = std::fs::remove_dir_all(&dir);
            (ast.doc_uid, ast.units)
        };

        let law_cur_xml = r#"<법령><기본정보><법령ID>123456</법령ID><법령명_한글>시험법</법령명_한글><법종구분>법률</법종구분><시행일자>20250101</시행일자></기본정보><조문><조문단위><조문번호>10</조문번호><조문가지번호>00</조문가지번호><조문내용>제10조(과태료) ① 1천만원 이하의 과태료를 부과하며 기준은 대통령령으로 정한다.</조문내용></조문단위></조문></법령>"#;
        let law_up_xml = r#"<법령><기본정보><법령ID>123456</법령ID><법령명_한글>시험법</법령명_한글><법종구분>법률</법종구분><시행일자>20270701</시행일자></기본정보><조문><조문단위><조문번호>10</조문번호><조문가지번호>00</조문가지번호><조문내용>제10조(과태료) ① 300만원 이하의 과태료를 부과하며 기준은 대통령령으로 정한다.</조문내용></조문단위></조문></법령>"#;
        let dec_cur_xml = r#"<법령><기본정보><법령ID>654321</법령ID><법령명_한글>시험법 시행령</법령명_한글><법종구분>대통령령</법종구분><시행일자>20250201</시행일자></기본정보><조문><조문단위><조문번호>5</조문번호><조문가지번호>00</조문가지번호><조문내용>제5조(부과기준) ① 법 제10조에 따른 과태료는 500만원으로 한다.</조문내용></조문단위><조문단위><조문번호>6</조문번호><조문가지번호>00</조문가지번호><조문내용>제6조(기존고아) ① 법 제99조에 따라 보고한다.</조문내용></조문단위></조문></법령>"#;
        // Unrelated upcoming amendment of the decree (new mst 444444, eff 2027-07-01) leaving 제5조 and 제6조 unchanged:
        let dec_up_xml = r#"<법령><기본정보><법령ID>654321</법령ID><법령명_한글>시험법 시행령</법령명_한글><법종구분>대통령령</법종구분><시행일자>20270701</시행일자></기본정보><조문><조문단위><조문번호>5</조문번호><조문가지번호>00</조문가지번호><조문내용>제5조(부과기준) ① 법 제10조에 따른 과태료는 500만원으로 한다.</조문내용></조문단위><조문단위><조문번호>6</조문번호><조문가지번호>00</조문가지번호><조문내용>제6조(기존고아) ① 법 제99조에 따라 보고한다.</조문내용></조문단위></조문></법령>"#;

        let (law_cur_uid, law_cur_u) = parse_eflaw("lcur", "eflaw_current", "111111", law_cur_xml);
        let (_law_up_uid, law_up_u) = parse_eflaw("lup", "eflaw_upcoming", "222222", law_up_xml);
        let (dec_cur_uid, dec_cur_u) = parse_eflaw("dcur", "eflaw_current", "333333", dec_cur_xml);
        let (_dec_up_uid, dec_up_u) = parse_eflaw("dup", "eflaw_upcoming", "444444", dec_up_xml);

        assert_eq!(law_cur_u[0].envelope.hierarchy_level, 1);
        assert_eq!(dec_cur_u[0].envelope.hierarchy_level, 2);

        let mut corpus = Vec::new();
        corpus.extend(law_cur_u);
        corpus.extend(law_up_u);
        corpus.extend(dec_cur_u);
        corpus.extend(dec_up_u);

        let citations = vec![
            mk_citation(
                UnitCoord(dec_cur_uid.clone(), "제5조".into(), None, None, None),
                UnitCoord(law_cur_uid.clone(), "제10조".into(), None, None, None),
                "제10조",
            ),
            mk_citation(
                UnitCoord(dec_cur_uid, "제6조".into(), None, None, None),
                UnitCoord(law_cur_uid, "제99조".into(), None, None, None),
                "제99조",
            ),
        ];

        let rep = analyze_as_of_impact(
            &corpus,
            &citations,
            &[],
            Some(date("2026-06-01")),
            date("2027-07-01"),
        )
        .unwrap();

        // Pre-existing 제99조 orphan citation existed on baseline (mst 333333) AND target (mst 444444),
        // so logical diffing must NOT report it as newly_introduced; only M3-LIMIT-INVERSION is new!
        assert_eq!(rep.baseline_findings.len(), 1);
        assert_eq!(rep.baseline_findings[0].rule_id, RULE_M3_ORPHAN_CITATION);
        assert_eq!(rep.target_findings.len(), 2);
        assert_eq!(rep.newly_introduced.len(), 1, "{:?}", rep.newly_introduced);
        assert_eq!(rep.newly_introduced[0].rule_id, RULE_M3_LIMIT_INVERSION);
        assert!(rep.resolved.is_empty());
    }

    #[test]
    fn inv10_adversarial_postposition_jorye_sihaenggyuchik_addendum_article_scope_and_comma_krw() {
        // 1) Mentioning `조례에 따라` before `대통령령으로 정한다` must NOT satisfy a LocalOrdinance delegation;
        //    and `조례시행규칙으로 정한다` must NOT satisfy a MinisterialOrdinance (`부령`) delegation.
        let law_ord_to_pres = mk_unit(
            CorpusKind::Law,
            1,
            "LAW-ADV",
            "2",
            "2027-01-01",
            "제10조",
            None,
            "종전의 조례에 따라 설치된 시설의 폐지 기준은 대통령령으로 정한다.",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let law_min_to_muni = mk_unit(
            CorpusKind::Law,
            1,
            "LAW-ADV",
            "2",
            "2027-01-01",
            "제11조",
            None,
            "세부 절차는 조례시행규칙으로 정한다.",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let ord_sub = mk_unit(
            CorpusKind::LocalOrdinance,
            5,
            "ORD-ADV",
            "1",
            "2025-01-01",
            "제3조",
            None,
            "조례 세부 규정이다.",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let min_sub = mk_unit(
            CorpusKind::Law,
            3,
            "RULE-ADV",
            "1",
            "2025-01-01",
            "제4조",
            None,
            "부령 세부 규정이다.",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let delegs = vec![
            mk_delegation(
                law_ord_to_pres.coord.clone(),
                Some(ord_sub.coord.clone()),
                DelegationTargetKind::LocalOrdinance,
                "조례로 정한다",
            ),
            mk_delegation(
                law_min_to_muni.coord.clone(),
                Some(min_sub.coord.clone()),
                DelegationTargetKind::MinisterialOrdinance,
                "부령으로 정한다",
            ),
        ];
        let rep = analyze_as_of_impact(
            &[law_ord_to_pres, law_min_to_muni, ord_sub, min_sub],
            &[],
            &delegs,
            None,
            date("2027-06-01"),
        )
        .unwrap();
        assert_eq!(rep.target_findings.len(), 2, "{:?}", rep.target_findings);

        // 2) Addendum `제2조(경과조치) ... 종전의 제20조에 따른 대통령령은 효력을 가진다` saves ONLY `제20조`
        //    (NOT `제2조`, NOT `제20조의2`, NOT `제25조`).
        let mk_stripped = |art: &str| {
            mk_unit(
                CorpusKind::Law,
                1,
                "LAW-ADD",
                "2",
                "2027-01-01",
                art,
                None,
                "위원회가 직접 정한다.",
                Lifecycle::Future,
                "2027-01-01",
                None,
            )
        };
        let u2 = mk_stripped("제2조");
        let u20 = mk_stripped("제20조");
        let u20_2 = mk_stripped("제20조의2");
        let u25 = mk_stripped("제25조");
        let add = mk_unit(
            CorpusKind::Law,
            1,
            "LAW-ADD",
            "2",
            "2027-01-01",
            "부칙 제2조",
            None,
            "제2조(경과조치) 이 법 시행 당시 종전의 제20조에 따른 대통령령은 효력을 가진다.",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let mk_dec = |art: &str| {
            mk_unit(
                CorpusKind::Law,
                2,
                "DEC-ADD",
                "1",
                "2025-01-01",
                art,
                None,
                "시행령 조항이다.",
                Lifecycle::Live,
                "2025-01-01",
                None,
            )
        };
        let d2 = mk_dec("제2조");
        let d20 = mk_dec("제20조");
        let d20_2 = mk_dec("제20조의2");
        let d25 = mk_dec("제25조");
        let add_delegs = vec![
            mk_delegation(
                u2.coord.clone(),
                Some(d2.coord.clone()),
                DelegationTargetKind::PresidentialDecree,
                "대통령령으로 정한다",
            ),
            mk_delegation(
                u20.coord.clone(),
                Some(d20.coord.clone()),
                DelegationTargetKind::PresidentialDecree,
                "대통령령으로 정한다",
            ),
            mk_delegation(
                u20_2.coord.clone(),
                Some(d20_2.coord.clone()),
                DelegationTargetKind::PresidentialDecree,
                "대통령령으로 정한다",
            ),
            mk_delegation(
                u25.coord.clone(),
                Some(d25.coord.clone()),
                DelegationTargetKind::PresidentialDecree,
                "대통령령으로 정한다",
            ),
        ];
        let rep_add = analyze_as_of_impact(
            &[
                u2,
                u20,
                u20_2,
                u25,
                add,
                d2.clone(),
                d20.clone(),
                d20_2.clone(),
                d25.clone(),
            ],
            &[],
            &add_delegs,
            None,
            date("2027-06-01"),
        )
        .unwrap();
        let add_primaries: Vec<UnitCoord> = rep_add
            .target_findings
            .iter()
            .map(|f| f.primary_coord.clone())
            .collect();
        assert_eq!(
            rep_add.target_findings.len(),
            3,
            "{:?}",
            rep_add.target_findings
        );
        assert!(!add_primaries.contains(&d20.coord));
        assert!(add_primaries.contains(&d2.coord));
        assert!(add_primaries.contains(&d20_2.coord));
        assert!(add_primaries.contains(&d25.coord));

        // 3) Comma+space list number (`기준 1, 500만원`) must NOT merge into `15,000,000원`,
        //    while `1억 5천만 원 이하` vs `2억 원` detects M3-LIMIT-INVERSION.
        let p_comma = mk_unit(
            CorpusKind::Law,
            1,
            "LAW-C",
            "1",
            "2027-01-01",
            "제10조",
            None,
            "과태료는 500만원 이하로 한다.",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let s_comma = mk_unit(
            CorpusKind::Law,
            2,
            "DEC-C",
            "1",
            "2025-01-01",
            "제5조",
            None,
            "부과기준 1, 500만원으로 한다.",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let rep_comma = analyze_as_of_impact(
            &[p_comma.clone(), s_comma.clone()],
            &[mk_citation(s_comma.coord, p_comma.coord, "제10조")],
            &[],
            None,
            date("2027-06-01"),
        )
        .unwrap();
        assert!(
            rep_comma.target_findings.is_empty(),
            "{:?}",
            rep_comma.target_findings
        );

        let p_eok = mk_unit(
            CorpusKind::Law,
            1,
            "LAW-E",
            "1",
            "2027-01-01",
            "제10조",
            None,
            "과징금은 1억 5천만 원 이하로 한다.",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let s_eok = mk_unit(
            CorpusKind::Law,
            2,
            "DEC-E",
            "1",
            "2025-01-01",
            "제5조",
            None,
            "과징금은 2억 원으로 한다.",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let rep_eok = analyze_as_of_impact(
            &[p_eok.clone(), s_eok.clone()],
            &[mk_citation(s_eok.coord, p_eok.coord, "제10조")],
            &[],
            None,
            date("2027-06-01"),
        )
        .unwrap();
        assert_eq!(rep_eok.target_findings.len(), 1);
        assert_eq!(rep_eok.target_findings[0].rule_id, RULE_M3_LIMIT_INVERSION);
    }

    #[test]
    fn inv06_edition_duplicate_citations_and_delegations_are_order_independent_and_deduplicated() {
        let doc = |raw_id: &str, mst: &str, eff: &str| DocUid {
            corpus: CorpusKind::Law,
            raw_id: raw_id.to_string(),
            mst: mst.to_string(),
            eff_date: date(eff),
        };

        // CX-1: current + upcoming citation edges to the same absent target unit.
        let law_cur = mk_unit(
            CorpusKind::Law,
            1,
            "EFLAW_CURRENT_123456_111111",
            "111111",
            "2025-01-01",
            "제10조",
            None,
            "제10조 목적 규정이다.",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let law_up = mk_unit(
            CorpusKind::Law,
            1,
            "EFLAW_UPCOMING_123456_222222",
            "222222",
            "2027-07-01",
            "제10조",
            None,
            "제10조 목적 규정이다.",
            Lifecycle::Future,
            "2027-07-01",
            None,
        );
        let dec_cur = mk_unit(
            CorpusKind::Law,
            2,
            "EFLAW_CURRENT_654321_333333",
            "333333",
            "2025-01-01",
            "제6조",
            None,
            "제6조 법 제99조에 따라 보고한다.",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let dec_up = mk_unit(
            CorpusKind::Law,
            2,
            "EFLAW_UPCOMING_654321_444444",
            "444444",
            "2027-07-01",
            "제6조",
            None,
            "제6조 법 제99조에 따라 보고한다.",
            Lifecycle::Future,
            "2027-07-01",
            None,
        );
        let cite_cur = mk_citation(
            dec_cur.coord.clone(),
            UnitCoord(
                doc("EFLAW_CURRENT_123456_111111", "111111", "2025-01-01"),
                "제99조".to_string(),
                None,
                None,
                None,
            ),
            "제99조",
        );
        let cite_up = mk_citation(
            dec_up.coord.clone(),
            UnitCoord(
                doc("EFLAW_UPCOMING_123456_222222", "222222", "2027-07-01"),
                "제99조".to_string(),
                None,
                None,
                None,
            ),
            "제99조",
        );
        let law_corpus = vec![law_cur, law_up, dec_cur, dec_up];
        let cite_fwd = analyze_as_of_impact(
            &law_corpus,
            &[cite_cur.clone(), cite_up.clone()],
            &[],
            None,
            date("2027-07-01"),
        )
        .unwrap();
        let cite_rev = analyze_as_of_impact(
            &law_corpus,
            &[cite_up, cite_cur],
            &[],
            None,
            date("2027-07-01"),
        )
        .unwrap();
        assert_eq!(
            cite_fwd.target_findings.len(),
            1,
            "{:?}",
            cite_fwd.target_findings
        );
        assert_eq!(cite_fwd.target_findings[0].rule_id, RULE_M3_ORPHAN_CITATION);
        assert_eq!(
            serde_json::to_vec(&cite_fwd).unwrap(),
            serde_json::to_vec(&cite_rev).unwrap(),
            "CX-1: citation edge input order changed serialized report bytes"
        );
        let cite_rel = &cite_fwd.target_findings[0].related_coords[0];
        assert_eq!(cite_rel.0.raw_id, "123456");
        assert_eq!(cite_rel.0.mst, "");
        assert_eq!(cite_rel.0.eff_date, date("2027-07-01"));

        // CX-2: current + upcoming delegation edges targeting the same absent coordinate.
        let law_deleg = mk_unit(
            CorpusKind::Law,
            1,
            "EFLAW_UPCOMING_700000_555",
            "555",
            "2027-01-01",
            "제20조",
            None,
            "제20조 세부 기준은 대통령령으로 정한다.",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let sub_cur = mk_unit(
            CorpusKind::Law,
            2,
            "EFLAW_CURRENT_700001_111",
            "111",
            "2025-01-01",
            "제1조",
            None,
            "시행령 목적 규정이다.",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let sub_up = mk_unit(
            CorpusKind::Law,
            2,
            "EFLAW_UPCOMING_700001_222",
            "222",
            "2027-01-01",
            "제1조",
            None,
            "시행령 목적 규정이다.",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let deleg_cur = mk_delegation(
            law_deleg.coord.clone(),
            Some(UnitCoord(
                doc("EFLAW_CURRENT_700001_111", "111", "2025-01-01"),
                "제8조".to_string(),
                None,
                None,
                None,
            )),
            DelegationTargetKind::PresidentialDecree,
            "대통령령으로 정한다",
        );
        let deleg_up = mk_delegation(
            law_deleg.coord.clone(),
            Some(UnitCoord(
                doc("EFLAW_UPCOMING_700001_222", "222", "2027-01-01"),
                "제8조".to_string(),
                None,
                None,
                None,
            )),
            DelegationTargetKind::PresidentialDecree,
            "대통령령으로 정한다",
        );
        let deleg_corpus = vec![law_deleg, sub_cur, sub_up];
        let deleg_fwd = analyze_as_of_impact(
            &deleg_corpus,
            &[],
            &[deleg_cur.clone(), deleg_up.clone()],
            None,
            date("2027-03-01"),
        )
        .unwrap();
        let deleg_rev = analyze_as_of_impact(
            &deleg_corpus,
            &[],
            &[deleg_up, deleg_cur],
            None,
            date("2027-03-01"),
        )
        .unwrap();
        assert_eq!(
            deleg_fwd.target_findings.len(),
            1,
            "{:?}",
            deleg_fwd.target_findings
        );
        assert_eq!(deleg_fwd.target_findings[0].rule_id, RULE_M3_DELEGATION_GAP);
        assert_eq!(
            serde_json::to_vec(&deleg_fwd).unwrap(),
            serde_json::to_vec(&deleg_rev).unwrap(),
            "CX-2: delegation edge input order changed serialized report bytes"
        );
        let deleg_rel = &deleg_fwd.target_findings[0].related_coords[0];
        assert_eq!(deleg_rel.0.raw_id, "700001");
        assert_eq!(deleg_rel.0.mst, "");
        assert_eq!(deleg_rel.0.eff_date, date("2027-03-01"));

        // CX-3: both editions' unlinked delegation edges describe one logical defect.
        let unl_cur = mk_unit(
            CorpusKind::Law,
            1,
            "EFLAW_CURRENT_810001_111",
            "111",
            "2025-01-01",
            "제20조",
            None,
            "제20조 세부 기준은 대통령령으로 정한다.",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let unl_up_full = mk_unit(
            CorpusKind::Law,
            1,
            "EFLAW_UPCOMING_810001_222",
            "222",
            "2027-01-01",
            "제21조",
            None,
            "제21조 전문 개편 규정이다.",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let unl_edge_cur = mk_delegation(
            unl_cur.coord.clone(),
            None,
            DelegationTargetKind::PresidentialDecree,
            "대통령령으로 정한다",
        );
        let unl_edge_up = mk_delegation(
            UnitCoord(
                doc("EFLAW_UPCOMING_810001_222", "222", "2027-01-01"),
                "제20조".to_string(),
                None,
                None,
                None,
            ),
            None,
            DelegationTargetKind::PresidentialDecree,
            "대통령령으로 정한다",
        );
        let unl_corpus = vec![unl_cur, unl_up_full];
        let unl_fwd = analyze_as_of_impact(
            &unl_corpus,
            &[],
            &[unl_edge_cur.clone(), unl_edge_up.clone()],
            None,
            date("2027-03-01"),
        )
        .unwrap();
        let unl_rev = analyze_as_of_impact(
            &unl_corpus,
            &[],
            &[unl_edge_up, unl_edge_cur],
            None,
            date("2027-03-01"),
        )
        .unwrap();
        assert_eq!(
            unl_fwd.target_findings.len(),
            1,
            "CX-3: edition-duplicate unlinked delegation findings: {:?}",
            unl_fwd.target_findings
        );
        assert_eq!(unl_fwd.target_findings[0].rule_id, RULE_M3_DELEGATION_GAP);
        assert_eq!(unl_fwd.target_findings[0].primary_coord.0.raw_id, "810001");
        assert_eq!(
            serde_json::to_vec(&unl_fwd).unwrap(),
            serde_json::to_vec(&unl_rev).unwrap(),
            "CX-3: unlinked delegation edge input order changed serialized report bytes"
        );
    }

    #[test]
    fn inv10_quantity_particle_zero_boundary_and_standalone_gregorian_year_guards() {
        let check_pair = |parent_txt: &str, sub_txt: &str| -> Vec<FindingRecord> {
            let p = mk_unit(
                CorpusKind::Law,
                1,
                "LAW-Q",
                "1",
                "2027-01-01",
                "제10조",
                None,
                parent_txt,
                Lifecycle::Future,
                "2027-01-01",
                None,
            );
            let s = mk_unit(
                CorpusKind::Law,
                2,
                "DEC-Q",
                "1",
                "2025-01-01",
                "제5조",
                None,
                sub_txt,
                Lifecycle::Live,
                "2025-01-01",
                None,
            );
            let cit = [mk_citation(s.coord.clone(), p.coord.clone(), "제10조")];
            analyze_as_of_impact(&[p, s], &cit, &[], None, date("2027-06-01"))
                .unwrap()
                .target_findings
        };

        // validNB-1: `의` and `간` unit continuations (`45일의 기간`, `45일간`, `15명의 위원`).
        assert_eq!(
            check_pair(
                "보존기간은 30일 이하로 한다.",
                "보존기간은 45일의 기간으로 한다."
            )
            .len(),
            1
        );
        assert_eq!(
            check_pair(
                "보존기간은 30일 이하로 한다.",
                "보존기간은 45일간 보존한다."
            )
            .len(),
            1
        );
        assert_eq!(
            check_pair(
                "위원은 10명 이하로 구성한다.",
                "위원은 15명의 위원으로 구성한다."
            )
            .len(),
            1
        );
        assert_eq!(
            check_pair(
                "보존기간은 30일 이하로 한다.",
                "보존기간은 45일 동안 보존한다."
            )
            .len(),
            1
        );
        assert_eq!(
            check_pair(
                "보존기간은 30일 이하로 한다.",
                "보존기간은 45일 이내로 한다."
            )
            .len(),
            1
        );
        assert_eq!(
            check_pair("보존기간은 30일 이하로 한다.", "보존기간은 30일로 한다.").len(),
            0
        );

        // validNB-2: zero boundary values (`0퍼센트 이하`, `0원 이하`, `0% 이하`).
        assert_eq!(
            check_pair("이자율은 0퍼센트 이하로 한다.", "이자율은 5퍼센트로 한다.").len(),
            1
        );
        assert_eq!(
            check_pair("과태료는 0원 이하로 한다.", "과태료는 100만원으로 한다.").len(),
            1
        );
        assert_eq!(
            check_pair("감경률은 0% 이하로 한다.", "감경률은 5%로 한다.").len(),
            1
        );
        assert_eq!(
            check_pair("과태료는 0원 이하로 한다.", "과태료는 0원으로 한다.").len(),
            0
        );

        // Standalone Gregorian year (`YYYY년`) is a calendar year, not a duration in months.
        assert!(check_pair(
            "시행연도는 2026년 이하로 한다.",
            "시행연도는 2027년으로 한다."
        )
        .is_empty());
        assert!(check_pair(
            "시행연도는 2026년 이하로 한다.",
            "시행연도는 2027년 이하로 한다."
        )
        .is_empty());
        // Duration in years remains a duration (positive control).
        assert_eq!(
            check_pair("보존기간은 3년 이하로 한다.", "보존기간은 5년으로 한다.").len(),
            1
        );

        // validNB-1: `초과로`/`초과인`/`초과의` strict lower bounds (tie with an inclusive ceiling).
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과로 한다."
            )
            .len(),
            1
        );
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과의 기간으로 한다."
            )
            .len(),
            1
        );
        assert_eq!(
            check_pair(
                "위원은 5명 이하로 구성한다.",
                "위원은 5명 초과인 위원으로 구성한다."
            )
            .len(),
            1
        );
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과로 보존한다."
            )
            .len(),
            1
        );
        // Existing `초과하여`/standalone `초과` behavior is unchanged.
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과하여 보존한다."
            )
            .len(),
            1
        );
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과 보존한다."
            )
            .len(),
            1
        );
        // Negative control: strict `초과로` on both sides agrees (no inversion).
        assert_eq!(
            check_pair(
                "보존기간은 45일 초과로 한다.",
                "보존기간은 45일 초과로 한다."
            )
            .len(),
            0
        );

        // validNB-2: `째`/`씩`/`짜리` unit continuations.
        assert_eq!(
            check_pair(
                "보존기간은 30일 이하로 한다.",
                "보존기간은 45일째 보존한다."
            )
            .len(),
            1
        );
        assert_eq!(
            check_pair("위원은 10명 이하로 구성한다.", "위원은 15명씩 구성한다.").len(),
            1
        );
        assert_eq!(
            check_pair(
                "위원은 1명 이하로 둘 수 있다.",
                "위원은 2인짜리 조로 구성한다."
            )
            .len(),
            1
        );
        // Negative controls: other continuations stay rejected, and `짜` alone is not `짜리`.
        assert_eq!(
            check_pair(
                "보존기간은 30일 이하로 한다.",
                "보존기간은 45일당 1회로 한다."
            )
            .len(),
            0
        );
        assert_eq!(
            check_pair(
                "위원은 5명 이하로 구성한다.",
                "위원은 10명짜 조로 구성한다."
            )
            .len(),
            0
        );
    }

    #[test]
    fn inv10_subordinate_gloss_mask_and_empty_intersection_tie_guards() {
        let check_pair = |parent_txt: &str, sub_txt: &str| -> Vec<FindingRecord> {
            let p = mk_unit(
                CorpusKind::Law,
                1,
                "LAW-G",
                "1",
                "2027-01-01",
                "제10조",
                None,
                parent_txt,
                Lifecycle::Future,
                "2027-01-01",
                None,
            );
            let s = mk_unit(
                CorpusKind::Law,
                2,
                "DEC-G",
                "1",
                "2025-01-01",
                "제5조",
                None,
                sub_txt,
                Lifecycle::Live,
                "2025-01-01",
                None,
            );
            let cit = [mk_citation(s.coord.clone(), p.coord.clone(), "제10조")];
            analyze_as_of_impact(&[p, s], &cit, &[], None, date("2027-06-01"))
                .unwrap()
                .target_findings
        };

        // 1) Subordinate law-reference parenthetical gloss is masked (`제10조(1천만원 이하)`).
        // Direct guard: masked for a subordinate unit, kept for a parent unit.
        assert!(!mask_non_quantity_spans("제10조(1천만원 이하)", true).contains("1천만원"));
        assert!(mask_non_quantity_spans("제10조(1천만원 이하)", false).contains("1천만원"));
        // With the gloss masked only the subordinate's own `300만원` is extracted -> no inversion.
        assert!(check_pair(
            "과태료는 500만원 이하로 한다.",
            "법 제10조(1천만원 이하)에 따른 과태료는 300만원으로 한다."
        )
        .is_empty());
        // Positive control: the same citation without the parenthetical still yields the finding.
        assert_eq!(
            check_pair(
                "과태료는 500만원 이하로 한다.",
                "법 제10조에 따른 과태료는 1천만원으로 한다."
            )
            .len(),
            1
        );

        // 2) Empty-intersection tie (`==`): subordinate lower bound equals statutory ceiling.
        assert_eq!(
            check_pair(
                "과태료는 500만원 미만으로 한다.",
                "과태료는 500만원 이상으로 한다."
            )
            .len(),
            1
        );
        assert_eq!(
            check_pair(
                "과태료는 500만원 이하로 한다.",
                "과태료는 500만원을 초과하는 금액으로 한다."
            )
            .len(),
            1
        );
        // Negative control: inclusive ceiling and inclusive floor meet at 500만원.
        assert!(check_pair(
            "과태료는 500만원 이하로 한다.",
            "과태료는 500만원 이상으로 한다."
        )
        .is_empty());

        // 3) Empty-intersection tie (`==`): subordinate upper bound equals statutory floor.
        assert_eq!(
            check_pair(
                "위원은 10명 이상으로 구성한다.",
                "위원은 10명 미만으로 구성한다."
            )
            .len(),
            1
        );
        assert_eq!(
            check_pair(
                "위원은 10명을 초과하는 기준으로 구성한다.",
                "위원은 10명 이하로 구성한다."
            )
            .len(),
            1
        );
        // Negative control: inclusive floor and inclusive ceiling meet at 10명.
        assert!(check_pair(
            "위원은 10명 이상으로 구성한다.",
            "위원은 10명 이하로 구성한다."
        )
        .is_empty());
    }

    #[test]
    fn inv10_chogwa_copula_conditional_and_attached_unit_compound_guards() {
        let check_pair = |parent_txt: &str, sub_txt: &str| -> Vec<FindingRecord> {
            let p = mk_unit(
                CorpusKind::Law,
                1,
                "LAW-C",
                "1",
                "2027-01-01",
                "제10조",
                None,
                parent_txt,
                Lifecycle::Future,
                "2027-01-01",
                None,
            );
            let s = mk_unit(
                CorpusKind::Law,
                2,
                "DEC-C",
                "1",
                "2025-01-01",
                "제5조",
                None,
                sub_txt,
                Lifecycle::Live,
                "2025-01-01",
                None,
            );
            let cit = [mk_citation(s.coord.clone(), p.coord.clone(), "제10조")];
            analyze_as_of_impact(&[p, s], &cit, &[], None, date("2027-06-01"))
                .unwrap()
                .target_findings
        };

        // 1) validNB-2: `초과이며` / `초과이고` / `초과시`(+ `초과시에`, `초과일 때`) strict lower bounds
        // violate an inclusive ceiling at the exact tie value (`(-inf, N] \cap (N, inf) = \emptyset`).
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과이며 별도로 정한다."
            )
            .len(),
            1,
            "chogwa-imyeo tie must be detected"
        );
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과이고 60일 이하로 한다."
            )
            .len(),
            1,
            "chogwa-igo tie must be detected"
        );
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과시 보고한다."
            )
            .len(),
            1,
            "chogwa-si tie must be detected"
        );
        assert_eq!(
            check_pair("보존기간은 45일 이하로 한다.", "보존기간은 45일 초과시.").len(),
            1,
            "clause-final chogwa-si tie must be detected"
        );
        assert_eq!(
            check_pair(
                "대기시간은 45분 이하로 한다.",
                "대기시간은 45분 초과시에 보고한다."
            )
            .len(),
            1,
            "chogwa-sie tie must be detected"
        );
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과시부터 적용한다."
            )
            .len(),
            1,
            "chogwa-sibuteo tie must be detected"
        );
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과이나 단축할 수 있다."
            )
            .len(),
            1,
            "chogwa-ina tie must be detected"
        );
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과이면 심의에 부친다."
            )
            .len(),
            1,
            "chogwa-imyeon tie must be detected"
        );
        assert_eq!(
            check_pair(
                "위원은 5명 이하로 구성한다.",
                "위원은 5명 초과일 때 해산한다."
            )
            .len(),
            1,
            "chogwa-il ttae tie must be detected"
        );
        assert_eq!(
            check_pair("위원은 5명 이하로 구성한다.", "위원은 5명 초과일.").len(),
            1,
            "clause-final chogwa-il tie must be detected"
        );
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과로서는 인정하지 아니한다."
            )
            .len(),
            1,
            "existing chogwa-roseo control must remain detected"
        );
        // Negative controls for validNB-2:
        // - Both sides share strict lower bound `> 45일` -> non-empty intersection, 0 findings.
        assert!(check_pair(
            "보존기간은 45일 초과이며 별도로 정한다.",
            "보존기간은 45일 초과이고 별도로 정한다."
        )
        .is_empty());
        assert!(check_pair(
            "보존기간은 45일 초과시 보고한다.",
            "보존기간은 45일 초과시 즉시 보고한다."
        )
        .is_empty());
        // - Compound nouns `초과시간` ("overtime hours") and `초과일수` ("excess day count")
        //   are not conditional `-시` / copula `-일`, so at tie 45 against `<= 45` they stay 0.
        assert!(check_pair(
            "대기시간은 45분 이하로 한다.",
            "대기시간은 45분 초과시간을 산정한다."
        )
        .is_empty());
        assert!(check_pair(
            "보존기간은 45일 이하로 한다.",
            "보존기간은 45일 초과일수를 산정한다."
        )
        .is_empty());

        // 2) validNB-3: attached compound unit suffixes `2인용` (`-용`), `3일분` (`-분`), `15명내외` (`-내외`).
        assert_eq!(
            check_pair("위원은 1명 이하로 둘 수 있다.", "위원은 2인용 설비를 둔다.").len(),
            1,
            "2인용 must be extracted as Count=2"
        );
        assert_eq!(
            check_pair("위원은 1명 이하로 둘 수 있다.", "위원은 2인용.").len(),
            1,
            "clause-final 2인용 must be extracted as Count=2"
        );
        assert_eq!(
            check_pair(
                "위원은 1명 이하로 둘 수 있다.",
                "위원은 2인용인 설비를 둔다."
            )
            .len(),
            1,
            "2인용인 copula form must be extracted as Count=2"
        );
        assert_eq!(
            check_pair("객실은 2인용 이하로 한다.", "객실은 4인용으로 한다.").len(),
            1,
            "2인용 이하 statutory ceiling must be classified as Upper"
        );
        assert_eq!(
            check_pair("투약량은 2일 이하로 한다.", "투약량은 3일분으로 한다.").len(),
            1,
            "3일분 must be extracted as DurationDays=3"
        );
        assert_eq!(
            check_pair(
                "투약량은 3일분 이하로 한다.",
                "투약량은 5일분의 약제를 지급한다."
            )
            .len(),
            1,
            "3일분 이하 statutory ceiling vs 5일분의 must be detected"
        );
        assert_eq!(
            check_pair(
                "위원은 10명 이하로 구성한다.",
                "위원은 15명내외로 구성한다."
            )
            .len(),
            1,
            "15명내외 must be extracted as Count=15 against ceiling 10"
        );
        assert_eq!(
            check_pair(
                "위원은 20명 이상으로 구성한다.",
                "위원은 15명내외의 위원으로 구성한다."
            )
            .len(),
            1,
            "15명내외 must be extracted as Count=15 against floor 20"
        );
        // Negative controls for validNB-3:
        // - Compliant quantities with the same suffixes produce 0 findings.
        assert!(check_pair("위원은 2명 이하로 둘 수 있다.", "위원은 2인용으로 한다.").is_empty());
        assert!(check_pair("투약량은 3일 이하로 한다.", "투약량은 3일분으로 한다.").is_empty());
        assert!(check_pair(
            "위원은 15명 이하로 구성한다.",
            "위원은 15명내외로 구성한다."
        )
        .is_empty());
        // - Unrelated Hangul nouns starting with `용`/`분`/`내` (`용역`, `분할`, `내부`, bare `내`) stay rejected.
        assert!(check_pair(
            "계약기간은 2일 이하로 한다.",
            "계약기간은 3일용역 계약에 따른다."
        )
        .is_empty());
        assert!(check_pair(
            "납부기한은 2일 이하로 한다.",
            "납부기한은 3일분할 납부로 한다."
        )
        .is_empty());
        assert!(check_pair(
            "위원은 10명 이하로 구성한다.",
            "위원은 15명내부 회의로 한다."
        )
        .is_empty());
        assert!(check_pair("위원은 10명 이하로 구성한다.", "위원은 15명내 구성한다.").is_empty());
        assert!(check_pair(
            "위원은 10명 이하로 구성한다.",
            "위원은 15명내외부 합동회의로 한다."
        )
        .is_empty());
        assert!(check_pair(
            "위원은 1명 이하로 둘 수 있다.",
            "위원은 2인짜리부서로 둔다."
        )
        .is_empty());
    }

    #[test]
    fn inv10_chogwa_passive_copula_attached_unit_and_quantity_compound_guards() {
        let check_pair = |parent_txt: &str, sub_txt: &str| -> Vec<FindingRecord> {
            let p = mk_unit(
                CorpusKind::Law,
                1,
                "LAW-C",
                "1",
                "2027-01-01",
                "제10조",
                None,
                parent_txt,
                Lifecycle::Future,
                "2027-01-01",
                None,
            );
            let s = mk_unit(
                CorpusKind::Law,
                2,
                "DEC-C",
                "1",
                "2025-01-01",
                "제5조",
                None,
                sub_txt,
                Lifecycle::Live,
                "2025-01-01",
                None,
            );
            let cit = [mk_citation(s.coord.clone(), p.coord.clone(), "제10조")];
            analyze_as_of_impact(&[p, s], &cit, &[], None, date("2027-06-01"))
                .unwrap()
                .target_findings
        };

        // 1) validNB-1: passive `초과되-` (`초과된`, `초과되는`, `초과됨`) is a strict lower bound
        // and violates an inclusive ceiling at the exact tie value.
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과된 기간으로 한다."
            )
            .len(),
            1,
            "chogwa-doeon tie must be detected"
        );
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과되는 기간으로 한다."
            )
            .len(),
            1,
            "chogwa-doeneun tie must be detected"
        );
        assert_eq!(
            check_pair("보존기간은 45일 이하로 한다.", "보존기간은 45일 초과됨.").len(),
            1,
            "clause-final chogwa-doem tie must be detected"
        );
        // Negative controls for passive `초과되-`:
        // - A compliant ceiling (46일) admits `> 45일`, so 0 findings.
        assert!(check_pair(
            "보존기간은 46일 이하로 한다.",
            "보존기간은 45일 초과된 기간으로 한다."
        )
        .is_empty());
        // - Both sides share the same strict lower bound -> non-empty intersection, 0 findings.
        assert!(check_pair(
            "보존기간은 45일 초과된 기간으로 한다.",
            "보존기간은 45일 초과되는 기간으로 한다."
        )
        .is_empty());
        // - Negated passive (`초과되지 않는` = not exceeding) is an inclusive upper bound, so
        //   it complies with a `<= 45일` ceiling instead of forming an empty intersection.
        assert!(check_pair(
            "보존기간은 45일 이하로 한다.",
            "보존기간은 45일 초과되지 않는 기간으로 한다."
        )
        .is_empty());

        // 2) validNB-1: spaceless copula `초과일때` / `초과일경우` (with optional particle).
        assert_eq!(
            check_pair(
                "위원은 5명 이하로 구성한다.",
                "위원은 5명 초과일때 해산한다."
            )
            .len(),
            1,
            "chogwa-ilttae tie must be detected"
        );
        assert_eq!(
            check_pair(
                "위원은 5명 이하로 구성한다.",
                "위원은 5명 초과일경우 해산한다."
            )
            .len(),
            1,
            "chogwa-ilgyeongu tie must be detected"
        );
        assert_eq!(
            check_pair(
                "위원은 5명 이하로 구성한다.",
                "위원은 5명 초과일때에는 해산한다."
            )
            .len(),
            1,
            "chogwa-ilttae-eneun tie must be detected"
        );
        // Negative controls for spaceless copula:
        // - Compound noun `초과일수` stays rejected.
        assert!(check_pair(
            "보존기간은 45일 이하로 한다.",
            "보존기간은 45일 초과일수를 산정한다."
        )
        .is_empty());
        // - Compliant ceiling admits `> 5명`.
        assert!(check_pair(
            "위원은 10명 이하로 구성한다.",
            "위원은 5명 초과일때 해산한다."
        )
        .is_empty());

        // 3) validNB-2: quantity compounds `3일분량` / `2인용량` and hedged `15명내외쯤`.
        assert_eq!(
            check_pair("투약량은 2일 이하로 한다.", "투약량은 3일분량으로 한다.").len(),
            1,
            "3일분량 must be extracted as DurationDays=3"
        );
        assert_eq!(
            check_pair("위원은 1명 이하로 둘 수 있다.", "위원은 2인용량으로 둔다.").len(),
            1,
            "2인용량 must be extracted as Count=2"
        );
        assert_eq!(
            check_pair(
                "위원은 10명 이하로 구성한다.",
                "위원은 15명내외쯤으로 구성한다."
            )
            .len(),
            1,
            "15명내외쯤 must be extracted as Count=15"
        );
        assert_eq!(
            check_pair("위원은 10명 이하로 구성한다.", "위원은 15명내외쯤.").len(),
            1,
            "clause-final 15명내외쯤 must be extracted as Count=15"
        );
        // Negative controls for validNB-2:
        // - Compliant ceilings produce 0 findings.
        assert!(check_pair("투약량은 3일 이하로 한다.", "투약량은 3일분량으로 한다.").is_empty());
        assert!(check_pair("위원은 2명 이하로 둘 수 있다.", "위원은 2인용량으로 둔다.").is_empty());
        assert!(check_pair(
            "위원은 15명 이하로 구성한다.",
            "위원은 15명내외쯤으로 구성한다."
        )
        .is_empty());
        // - Unrelated compounds `3일용역` / `3일분할` / `15명내부` / `15명내외부` stay rejected.
        assert!(check_pair(
            "계약기간은 2일 이하로 한다.",
            "계약기간은 3일용역 계약에 따른다."
        )
        .is_empty());
        assert!(check_pair(
            "납부기한은 2일 이하로 한다.",
            "납부기한은 3일분할 납부로 한다."
        )
        .is_empty());
        assert!(check_pair(
            "위원은 10명 이하로 구성한다.",
            "위원은 15명내부 회의로 한다."
        )
        .is_empty());
        assert!(check_pair(
            "위원은 10명 이하로 구성한다.",
            "위원은 15명내외부 회의로 한다."
        )
        .is_empty());

        // 4) validNB-3: spaceless unit+`초과` (`45일초과시`) forwards to polarity classification.
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일초과시 보고한다."
            )
            .len(),
            1,
            "45일초과시 tie must be detected"
        );
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일초과시에 보고한다."
            )
            .len(),
            1,
            "45일초과시에 tie must be detected"
        );
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일초과되는 기간으로 한다."
            )
            .len(),
            1,
            "attached unit + passive 45일초과되는 tie must be detected"
        );
        // Negative controls for validNB-3:
        // - Compound nouns `45일초과시간` / `45일초과시점` stay rejected (`invalidNB-1` non-regression).
        assert!(check_pair(
            "보존기간은 45일 이하로 한다.",
            "보존기간은 45일초과시간을 산정한다."
        )
        .is_empty());
        assert!(check_pair(
            "보존기간은 45일 이하로 한다.",
            "보존기간은 45일초과시점을 정한다."
        )
        .is_empty());
        // - Compliant ceiling admits `> 45일`.
        assert!(check_pair(
            "보존기간은 46일 이하로 한다.",
            "보존기간은 45일초과시 보고한다."
        )
        .is_empty());

        // 5) Hedging suffixes attached without a space: `쯤` alone and `내외(쯤)` after a
        //    unit or a quantity compound (`분량`/`용량`) extract the same fixed value as
        //    the spaced forms and the existing `15명내외쯤`.
        assert_eq!(
            check_pair(
                "위원은 10명 이하로 구성한다.",
                "위원은 15명쯤으로 구성한다."
            )
            .len(),
            1,
            "15명쯤 must be extracted as Count=15"
        );
        assert_eq!(
            check_pair("투약량은 2일 이하로 한다.", "투약량은 3일쯤으로 한다.").len(),
            1,
            "3일쯤 must be extracted as DurationDays=3"
        );
        assert_eq!(
            check_pair("투약량은 2일 이하로 한다.", "투약량은 3일분량쯤으로 한다.").len(),
            1,
            "3일분량쯤 must be extracted as DurationDays=3"
        );
        assert_eq!(
            check_pair("투약량은 2일 이하로 한다.", "투약량은 3일분량내외로 한다.").len(),
            1,
            "3일분량내외 must be extracted as DurationDays=3"
        );
        assert_eq!(
            check_pair(
                "투약량은 2일 이하로 한다.",
                "투약량은 3일분량내외쯤으로 한다."
            )
            .len(),
            1,
            "3일분량내외쯤 must be extracted as DurationDays=3"
        );
        assert_eq!(
            check_pair(
                "위원은 1명 이하로 둘 수 있다.",
                "위원은 2인용량쯤으로 둔다."
            )
            .len(),
            1,
            "2인용량쯤 must be extracted as Count=2"
        );
        assert_eq!(
            check_pair(
                "위원은 1명 이하로 둘 수 있다.",
                "위원은 2인용량내외쯤으로 둔다."
            )
            .len(),
            1,
            "2인용량내외쯤 must be extracted as Count=2"
        );
        // Negative controls for hedging suffixes:
        // - Compliant ceiling admits the hedged fixed value.
        assert!(check_pair(
            "위원은 15명 이하로 구성한다.",
            "위원은 15명쯤으로 구성한다."
        )
        .is_empty());
        // - Unrelated compounds `3일분량계` / `2인용량계` / `3일분량내외부` stay rejected.
        assert!(check_pair(
            "투약량은 2일 이하로 한다.",
            "투약량은 3일분량계로 산정한다."
        )
        .is_empty());
        assert!(check_pair(
            "위원은 1명 이하로 둘 수 있다.",
            "위원은 2인용량계로 산정한다."
        )
        .is_empty());
        assert!(check_pair(
            "투약량은 2일 이하로 한다.",
            "투약량은 3일분량내외부 회의로 한다."
        )
        .is_empty());

        // 6) Negated passive/active endings (`않으며`, `않도록`, `않게`, `않고`, spaceless
        //    `안된다`, `아니된다`, `못하는`) are inclusive upper bounds, not strict lower
        //    bounds, so they comply with a `<= 45일` ceiling at the tie value.
        for sub_txt in [
            "보존기간은 45일 초과되지 않으며 관리한다.",
            "보존기간은 45일 초과되지 않도록 관리한다.",
            "보존기간은 45일 초과되지 않게 관리한다.",
            "보존기간은 45일 초과되지 않고 관리한다.",
            "보존기간은 45일 초과되어서는 안된다.",
            "보존기간은 45일 초과되어서는 아니된다.",
            "보존기간은 45일초과되지 않으며 관리한다.",
            "보존기간은 45일 초과하지 않으며 관리한다.",
            "보존기간은 45일 초과하지 않도록 관리한다.",
            "보존기간은 45일 초과하지 못하는 기간으로 한다.",
        ] {
            assert!(
                check_pair("보존기간은 45일 이하로 한다.", sub_txt).is_empty(),
                "negated exceed form must not be a strict lower bound: {sub_txt}"
            );
        }
        // Positive control: the non-negated passive still detects at the tie value.
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과되어 보고한다."
            )
            .len(),
            1,
            "non-negated chogwa-doeo tie must be detected"
        );

        // 7) Contracted passive `돼`/`됐` (`초과돼야`, `초과됐을`, `초과돼도`) is a strict
        //    lower bound like the uncontracted `초과되어야`/`초과되었을`.
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과돼야 한다."
            )
            .len(),
            1,
            "contracted chogwa-dwaeya tie must be detected"
        );
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과됐을 때 보고한다."
            )
            .len(),
            1,
            "contracted chogwa-dwaesseul tie must be detected"
        );
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과돼도 된다."
            )
            .len(),
            1,
            "contracted chogwa-dwaedo tie must be detected"
        );
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일초과돼야 한다."
            )
            .len(),
            1,
            "attached unit + contracted passive 45일초과돼야 tie must be detected"
        );
        // Negative controls for contracted passive:
        // - Compliant ceiling admits `> 45일`.
        assert!(check_pair(
            "보존기간은 46일 이하로 한다.",
            "보존기간은 45일 초과돼야 한다."
        )
        .is_empty());
        // - Negated contracted passive is an inclusive upper bound (spaced and spaceless).
        assert!(check_pair(
            "보존기간은 45일 이하로 한다.",
            "보존기간은 45일 초과돼서는 안 된다."
        )
        .is_empty());
        assert!(check_pair(
            "보존기간은 45일 이하로 한다.",
            "보존기간은 45일 초과돼서는 안된다."
        )
        .is_empty());
    }

    #[test]
    fn inv10_validnb7_spaceless_polarity_hedge_negation_comma_decimal_copula_guards() {
        let check_pair = |parent_txt: &str, sub_txt: &str| -> Vec<FindingRecord> {
            let p = mk_unit(
                CorpusKind::Law,
                1,
                "LAW-V7",
                "1",
                "2027-01-01",
                "제10조",
                None,
                parent_txt,
                Lifecycle::Future,
                "2027-01-01",
                None,
            );
            let s = mk_unit(
                CorpusKind::Law,
                2,
                "DEC-V7",
                "1",
                "2025-01-01",
                "제5조",
                None,
                sub_txt,
                Lifecycle::Live,
                "2025-01-01",
                None,
            );
            let cit = [mk_citation(s.coord.clone(), p.coord.clone(), "제10조")];
            analyze_as_of_impact(&[p, s], &cit, &[], None, date("2027-06-01"))
                .unwrap()
                .target_findings
        };

        // 1) Spaceless polarity suffixes `미만`/`부터`/`까지` after `일`/`명`/`인` classify
        //    like their spaced forms (strict upper / inclusive lower / inclusive upper).
        for (parent_txt, sub_txt) in [
            (
                "보존기간은 45일 이상으로 한다.",
                "보존기간은 45일미만으로 한다.",
            ),
            (
                "보존기간은 45일 미만으로 한다.",
                "보존기간은 45일부터로 한다.",
            ),
            (
                "보존기간은 45일 초과로 한다.",
                "보존기간은 45일까지로 한다.",
            ),
            (
                "위원은 15명 이상으로 구성한다.",
                "위원은 15명미만으로 구성한다.",
            ),
            (
                "위원은 15명 미만으로 구성한다.",
                "위원은 15명부터로 구성한다.",
            ),
            (
                "위원은 15명 초과로 구성한다.",
                "위원은 15명까지로 구성한다.",
            ),
            (
                "위원은 15인 이상으로 구성한다.",
                "위원은 15인미만으로 구성한다.",
            ),
            (
                "위원은 15인 미만으로 구성한다.",
                "위원은 15인부터로 구성한다.",
            ),
            (
                "위원은 15인 초과로 구성한다.",
                "위원은 15인까지로 구성한다.",
            ),
        ] {
            assert_eq!(
                check_pair(parent_txt, sub_txt).len(),
                1,
                "spaceless polarity suffix must be detected: {sub_txt}"
            );
        }
        // Negative control: a compatible floor admits `< 45일`.
        assert!(check_pair(
            "보존기간은 44일 이상으로 한다.",
            "보존기간은 45일미만으로 한다."
        )
        .is_empty());

        // 2) Spaceless hedging suffixes `정도`/`안팎`/`남짓` (also `정도쯤`, and after the
        //    quantity compound `분량`) extract the same fixed value as the spaced forms.
        for sub_txt in [
            "위원은 15명정도로 구성한다.",
            "위원은 15명안팎으로 구성한다.",
            "위원은 15명남짓으로 구성한다.",
            "위원은 15명정도쯤으로 구성한다.",
        ] {
            assert_eq!(
                check_pair("위원은 10명 이하로 구성한다.", sub_txt).len(),
                1,
                "spaceless hedge suffix must be extracted as Count=15: {sub_txt}"
            );
        }
        assert_eq!(
            check_pair("투약량은 2일 이하로 한다.", "투약량은 3일분량정도로 한다.").len(),
            1,
            "3일분량정도 must be extracted as DurationDays=3"
        );
        // Negative controls: unrelated compounds and per-unit `당` stay rejected, and a
        // compliant ceiling admits the hedged fixed value.
        for sub_txt in [
            "위원은 15명정도계로 산정한다.",
            "위원은 15명안팎부로 산정한다.",
            "위원은 15명남짓계로 산정한다.",
            "위원은 15명당으로 산정한다.",
        ] {
            assert!(
                check_pair("위원은 10명 이하로 구성한다.", sub_txt).is_empty(),
                "unrelated compound must stay rejected: {sub_txt}"
            );
        }
        assert!(check_pair("투약량은 2일 이하로 한다.", "투약량은 3일당으로 산정한다.").is_empty());
        assert!(check_pair(
            "위원은 15명 이하로 구성한다.",
            "위원은 15명정도로 구성한다."
        )
        .is_empty());

        // 3) Remaining negated endings (`않음`/`않을`/`않아도`/`못할`/`못함`/`안됨`/`안될`/
        //    `아니됨`) are inclusive upper bounds, not strict lower bounds.
        for sub_txt in [
            "보존기간은 45일 초과되지 않음으로 한다.",
            "보존기간은 45일 초과되지 않을 경우로 한다.",
            "보존기간은 45일 초과되지 않아도 된다.",
            "보존기간은 45일 초과되지 못할 경우로 한다.",
            "보존기간은 45일 초과하지 않음으로 한다.",
            "보존기간은 45일 초과하지 않을 경우로 한다.",
            "보존기간은 45일 초과하지 못할 경우로 한다.",
            "보존기간은 45일 초과하지 못함으로 한다.",
            "보존기간은 45일 초과되어서는 안됨으로 한다.",
            "보존기간은 45일 초과되어서는 안될 경우로 한다.",
            "보존기간은 45일 초과되어서는 아니됨으로 한다.",
            "보존기간은 45일초과되지 않음으로 한다.",
        ] {
            assert!(
                check_pair("보존기간은 45일 이하로 한다.", sub_txt).is_empty(),
                "negated exceed form must not be a strict lower bound: {sub_txt}"
            );
        }
        // Positive control: the non-negated passive still detects at the tie value.
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과됨으로 한다."
            )
            .len(),
            1,
            "non-negated chogwa-doem tie must be detected"
        );

        // 4) Comma-grouped quantities parse as one number in every dimension.
        for (parent_txt, sub_txt) in [
            (
                "위원은 500명 이하로 구성한다.",
                "위원은 1,000명으로 구성한다.",
            ),
            (
                "보존기간은 500일 이하로 한다.",
                "보존기간은 1,000일로 한다.",
            ),
            (
                "보존기간은 500개월 이하로 한다.",
                "보존기간은 1,000개월로 한다.",
            ),
            (
                "대기시간은 500분 이하로 한다.",
                "대기시간은 1,000분으로 한다.",
            ),
            (
                "대기시간은 500시간 이하로 한다.",
                "대기시간은 1,000시간으로 한다.",
            ),
            (
                "과태료는 500만원 이하로 한다.",
                "과태료는 1,000만원으로 한다.",
            ),
        ] {
            assert_eq!(
                check_pair(parent_txt, sub_txt).len(),
                1,
                "comma-grouped quantity must be detected: {sub_txt}"
            );
        }
        // Negative controls: a comma-grouped ceiling admits smaller subordinate values
        // (previously the ceiling misparsed as `000` and produced false findings).
        assert!(check_pair(
            "위원은 1,000명 이하로 구성한다.",
            "위원은 15명으로 구성한다."
        )
        .is_empty());
        assert!(check_pair(
            "보존기간은 1,000년 이하로 한다.",
            "보존기간은 15개월로 한다."
        )
        .is_empty());
        assert!(check_pair(
            "과태료는 1,000만원 이하로 한다.",
            "과태료는 500만원으로 한다."
        )
        .is_empty());
        assert_eq!(
            check_pair(
                "위원은 500인 이하로 구성한다.",
                "위원은 1,000인으로 구성한다."
            )
            .len(),
            1,
            "comma-grouped 1,000인 must be detected"
        );
        // Malformed numeric tokens must not leak their tail as a standalone quantity.
        assert!(check_pair(
            "위원은 10명 이하로 구성한다.",
            "위원은 12,34명으로 구성한다."
        )
        .is_empty());
        assert!(check_pair("투약량은 2일 이하로 한다.", "투약량은 1.5.5일로 한다.").is_empty());

        // 4b) Decimal quantities parse as exact rationals, not as their fractional tail.
        for (parent_txt, sub_txt) in [
            ("투약량은 2일 이하로 한다.", "투약량은 1.5일로 한다."),
            (
                "대기시간은 3시간 이하로 한다.",
                "대기시간은 2.5시간으로 한다.",
            ),
            (
                "보존기간은 2개월 이하로 한다.",
                "보존기간은 1.5개월로 한다.",
            ),
            ("보존기간은 2년 이하로 한다.", "보존기간은 1.5년으로 한다."),
            ("위원은 2명 이하로 구성한다.", "위원은 1.5명으로 구성한다."),
            ("과태료는 2만원 이하로 한다.", "과태료는 1.5만원으로 한다."),
            ("과태료는 2억원 이하로 한다.", "과태료는 1.5억원으로 한다."),
            ("비율은 2퍼센트 이하로 한다.", "비율은 1.5퍼센트로 한다."),
        ] {
            assert!(
                check_pair(parent_txt, sub_txt).is_empty(),
                "decimal quantity must not be misparsed as its tail: {sub_txt}"
            );
        }
        // Positive controls: decimal values above a smaller ceiling still detect, and a
        // decimal ceiling is enforced against an integer subordinate value.
        for (parent_txt, sub_txt) in [
            ("투약량은 1일 이하로 한다.", "투약량은 1.5일로 한다."),
            ("위원은 1명 이하로 구성한다.", "위원은 1.5명으로 구성한다."),
            ("과태료는 1만원 이하로 한다.", "과태료는 1.5만원으로 한다."),
            ("과태료는 1억원 이하로 한다.", "과태료는 1.5억원으로 한다."),
            ("비율은 1퍼센트 이하로 한다.", "비율은 1.5퍼센트로 한다."),
            ("과태료는 1천원 이하로 한다.", "과태료는 1.5천원으로 한다."),
            ("투약량은 1.5일 이하로 한다.", "투약량은 3일로 한다."),
        ] {
            assert_eq!(
                check_pair(parent_txt, sub_txt).len(),
                1,
                "decimal quantity must be detected: {sub_txt}"
            );
        }

        // 5) Copula/nominal `초과` forms (`이다`/`입니다`/`이므로`/`이거나`/`이라서`/`이지`/
        //    `일수록`/`일지라도`/`일망정`/`함`/`함이`, `일때까지`/`일경우부터`) are strict
        //    lower bounds at the tie value.
        for sub_txt in [
            "보존기간은 45일 초과이다.",
            "보존기간은 45일 초과입니다.",
            "보존기간은 45일 초과이므로 보고한다.",
            "보존기간은 45일 초과이거나 보고한다.",
            "보존기간은 45일 초과이라서 보고한다.",
            "보존기간은 45일 초과이지 그 이하가 아니다.",
            "보존기간은 45일 초과일수록 보고한다.",
            "보존기간은 45일 초과일지라도 보고한다.",
            "보존기간은 45일 초과일망정 보고한다.",
            "보존기간은 45일 초과함.",
            "보존기간은 45일 초과함이 확인되면 보고한다.",
            "보존기간은 45일 초과일때까지 보고한다.",
            "보존기간은 45일 초과일경우부터 보고한다.",
        ] {
            assert_eq!(
                check_pair("보존기간은 45일 이하로 한다.", sub_txt).len(),
                1,
                "copula/nominal chogwa form must be detected: {sub_txt}"
            );
        }
        // Negative controls: compound noun `초과액` stays rejected, and a compliant
        // ceiling admits `> 45일`.
        assert!(check_pair(
            "보존기간은 45일 이하로 한다.",
            "보존기간은 45일 초과액을 산정한다."
        )
        .is_empty());
        assert!(check_pair("보존기간은 46일 이하로 한다.", "보존기간은 45일 초과이다.").is_empty());

        // 7) Passive `될`/`됩` (`초과될 경우`, `초과됩니다`) regression coverage.
        for sub_txt in [
            "보존기간은 45일 초과될 경우 보고한다.",
            "보존기간은 45일 초과됩니다.",
        ] {
            assert_eq!(
                check_pair("보존기간은 45일 이하로 한다.", sub_txt).len(),
                1,
                "passive doel/doem-ni-da tie must be detected: {sub_txt}"
            );
        }
        // Negative controls: compliant ceiling, and negated `초과될 수 없다` upper bound.
        assert!(check_pair(
            "보존기간은 46일 이하로 한다.",
            "보존기간은 45일 초과될 경우 보고한다."
        )
        .is_empty());
        assert!(check_pair(
            "보존기간은 45일 이하로 한다.",
            "보존기간은 45일 초과될 수 없다."
        )
        .is_empty());
    }

    #[test]
    fn inv10_polarity_hedge_chogwa_im_and_mimanjok_guards() {
        let check_pair = |parent_txt: &str, sub_txt: &str| -> Vec<FindingRecord> {
            let p = mk_unit(
                CorpusKind::Law,
                1,
                "LAW-V8",
                "1",
                "2027-01-01",
                "제10조",
                None,
                parent_txt,
                Lifecycle::Future,
                "2027-01-01",
                None,
            );
            let s = mk_unit(
                CorpusKind::Law,
                2,
                "DEC-V8",
                "1",
                "2025-01-01",
                "제5조",
                None,
                sub_txt,
                Lifecycle::Live,
                "2025-01-01",
                None,
            );
            let cit = [mk_citation(s.coord.clone(), p.coord.clone(), "제10조")];
            analyze_as_of_impact(&[p, s], &cit, &[], None, date("2027-06-01"))
                .unwrap()
                .target_findings
        };

        // 1) Spaceless hedge directly after a polarity marker keeps that polarity:
        //    `미만쯤`/`미만정도` strict upper, `초과남짓`/`초과안팎` strict lower,
        //    `이상쯤` inclusive lower, `이하쯤` inclusive upper, `부터쯤`/`까지쯤`.
        for (parent_txt, sub_txt) in [
            (
                "위원은 10명 이상으로 구성한다.",
                "위원은 10명미만쯤으로 구성한다.",
            ),
            (
                "위원은 10명 이상으로 구성한다.",
                "위원은 10명미만정도로 구성한다.",
            ),
            (
                "위원은 10명 이상으로 구성한다.",
                "위원은 10명미만안팎으로 구성한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일초과남짓으로 한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일초과안팎으로 한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과남짓으로 한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일초과쯤으로 한다.",
            ),
            (
                "위원은 10명 미만으로 구성한다.",
                "위원은 10명이상쯤으로 구성한다.",
            ),
            (
                "위원은 10명 미만으로 구성한다.",
                "위원은 10명이상정도로 구성한다.",
            ),
            (
                "위원은 10명 초과로 구성한다.",
                "위원은 10명이하쯤으로 구성한다.",
            ),
            (
                "보존기간은 45일 미만으로 한다.",
                "보존기간은 45일부터쯤으로 한다.",
            ),
            (
                "보존기간은 45일 초과로 한다.",
                "보존기간은 45일까지쯤으로 한다.",
            ),
        ] {
            assert_eq!(
                check_pair(parent_txt, sub_txt).len(),
                1,
                "spaceless hedge after polarity must be detected: {sub_txt}"
            );
        }
        // Negative controls: compliant bounds admit the hedged polarity value, and
        // hedge compounds without a boundary stay rejected.
        for (parent_txt, sub_txt) in [
            (
                "위원은 9명 이상으로 구성한다.",
                "위원은 10명미만쯤으로 구성한다.",
            ),
            (
                "보존기간은 46일 이하로 한다.",
                "보존기간은 45일초과남짓으로 한다.",
            ),
            (
                "위원은 11명 미만으로 구성한다.",
                "위원은 10명이상쯤으로 구성한다.",
            ),
            (
                "위원은 10명 이상으로 구성한다.",
                "위원은 10명미만쯤계로 구성한다.",
            ),
            (
                "위원은 10명 이상으로 구성한다.",
                "위원은 10명미만정도계로 구성한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일초과남짓계로 한다.",
            ),
            (
                "위원은 10명 미만으로 구성한다.",
                "위원은 10명이상쯤계로 구성한다.",
            ),
            (
                "위원은 10명 초과로 구성한다.",
                "위원은 10명이하정도계로 구성한다.",
            ),
        ] {
            assert!(
                check_pair(parent_txt, sub_txt).is_empty(),
                "compliant/compound hedge form must not be detected: {sub_txt}"
            );
        }

        // 2) Nominal `초과임-` (`임이`/`임에도`/`임을`/`임으로`) is a strict lower bound.
        for sub_txt in [
            "보존기간은 45일 초과임이 확인되면 보고한다.",
            "보존기간은 45일 초과임에도 보고한다.",
            "보존기간은 45일 초과임을 보고한다.",
            "보존기간은 45일 초과임으로 보고한다.",
            "보존기간은 45일초과임이 확인되면 보고한다.",
        ] {
            assert_eq!(
                check_pair("보존기간은 45일 이하로 한다.", sub_txt).len(),
                1,
                "chogwa-im nominal tie must be detected: {sub_txt}"
            );
        }
        // Negative controls: compounds `초과임대`/`초과임차` stay rejected and a
        // compliant ceiling admits `> 45일`.
        for sub_txt in [
            "보존기간은 45일 초과임대로 산정한다.",
            "보존기간은 45일 초과임차로 산정한다.",
        ] {
            assert!(
                check_pair("보존기간은 45일 이하로 한다.", sub_txt).is_empty(),
                "chogwa-im compound must stay rejected: {sub_txt}"
            );
        }
        assert!(check_pair(
            "보존기간은 46일 이하로 한다.",
            "보존기간은 45일 초과임이 확인되면 보고한다."
        )
        .is_empty());

        // 3) `미만족` (`미`+`만족`) is not the strict upper bound `미만`, spaced or not,
        //    even against a floor above the quantity (no fixed-value leak).
        for (parent_txt, sub_txt) in [
            (
                "위원은 10명 이상으로 구성한다.",
                "위원은 10명 미만족으로 구성한다.",
            ),
            (
                "위원은 11명 이상으로 구성한다.",
                "위원은 10명 미만족으로 구성한다.",
            ),
            (
                "위원은 11명 이상으로 구성한다.",
                "위원은 10명미만족으로 구성한다.",
            ),
            (
                "보존기간은 46일 이상으로 한다.",
                "보존기간은 45일 미만족으로 한다.",
            ),
        ] {
            assert!(
                check_pair(parent_txt, sub_txt).is_empty(),
                "mimanjok must not be read as a 미만 bound: {sub_txt}"
            );
        }
        // Positive control: the real `미만` bound still detects at the tie value,
        // and `초과족` remains a non-bound at the tie value.
        assert_eq!(
            check_pair(
                "위원은 10명 이상으로 구성한다.",
                "위원은 10명 미만으로 구성한다."
            )
            .len(),
            1,
            "real miman tie must still be detected"
        );
        assert!(check_pair(
            "위원은 10명 이하로 구성한다.",
            "위원은 10명 초과족으로 구성한다."
        )
        .is_empty());
    }

    #[test]
    fn inv10_chogwa_hedge_garang_and_geuncheo_guards() {
        let check_pair = |parent_txt: &str, sub_txt: &str| -> Vec<FindingRecord> {
            let p = mk_unit(
                CorpusKind::Law,
                1,
                "LAW-V8",
                "1",
                "2027-01-01",
                "제10조",
                None,
                parent_txt,
                Lifecycle::Future,
                "2027-01-01",
                None,
            );
            let s = mk_unit(
                CorpusKind::Law,
                2,
                "DEC-V8",
                "1",
                "2025-01-01",
                "제5조",
                None,
                sub_txt,
                Lifecycle::Live,
                "2025-01-01",
                None,
            );
            let cit = [mk_citation(s.coord.clone(), p.coord.clone(), "제10조")];
            analyze_as_of_impact(&[p, s], &cit, &[], None, date("2027-06-01"))
                .unwrap()
                .target_findings
        };

        // 1) Spaceless `가량`/`근처` hedges directly after `초과` keep the strict-lower
        //    polarity, matching the already-accepted `쯤`/`내외`/`정도`/`안팎`/`남짓` forms
        //    (`45일초과가량`, `45일초과가량으로`, `45일초과근처`).
        for sub_txt in [
            "보존기간은 45일초과가량으로 한다.",
            "보존기간은 45일초과가량.",
            "보존기간은 45일 초과가량으로 한다.",
            "보존기간은 45일초과근처.",
            "보존기간은 45일초과근처로 한다.",
            "보존기간은 45일 초과근처로 한다.",
        ] {
            assert_eq!(
                check_pair("보존기간은 45일 이하로 한다.", sub_txt).len(),
                1,
                "chogwa + 가량/근처 hedge must be a strict lower bound: {sub_txt}"
            );
        }
        // Symmetric `미만` + `가량`/`근처` (boundary-only check already admitted these)
        // stays a strict upper bound, so both polarities stay aligned.
        for sub_txt in [
            "보존기간은 45일미만가량으로 한다.",
            "보존기간은 45일미만근처로 한다.",
        ] {
            assert_eq!(
                check_pair("보존기간은 45일 이상으로 한다.", sub_txt).len(),
                1,
                "miman + 가량/근처 hedge must stay a strict upper bound: {sub_txt}"
            );
        }

        // 2) Negative controls: a compliant ceiling admits the hedged value, hedge
        //    compounds without a word/particle boundary stay rejected, a standalone
        //    hedge after a plain quantity is a fixed value (not a bound), and `가량`/`근처`
        //    in an unrelated clause never create an inversion.
        for (parent_txt, sub_txt) in [
            (
                "보존기간은 46일 이하로 한다.",
                "보존기간은 45일초과가량으로 한다.",
            ),
            (
                "보존기간은 46일 이하로 한다.",
                "보존기간은 45일초과근처로 한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일초과가량계로 한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일초과근처계로 한다.",
            ),
            (
                "위원은 10명 이상으로 구성한다.",
                "위원은 12명가량으로 구성한다.",
            ),
            (
                "위원은 10명 이상으로 구성한다.",
                "위원은 12명 근처로 구성한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 이하로 하며 시설 근처에 게시한다.",
            ),
        ] {
            assert!(
                check_pair(parent_txt, sub_txt).is_empty(),
                "compliant/compound/unrelated 가량·근처 form must not be detected: {sub_txt}"
            );
        }

        // 3) `미만`-side compound negatives and hedged-boundary guards: a spaceless hedge
        //    compound that lacks a word/particle boundary after `미만`/`이하`/`이상` must stay
        //    rejected on both the duration (`일`) and headcount (`명`) paths — including
        //    `미만가량계로`, where the `가` particle collision alone would let the unit
        //    continuation through, and `이하근처계로`/`이상근처계로`, where the hedge boundary
        //    guard (`hedge_tail_boundary_ok`) is the only thing stopping an inversion.
        for (parent_txt, sub_txt) in [
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일미만가량계로 한다.",
            ),
            (
                "보존기간은 45일 이상으로 한다.",
                "보존기간은 45일미만가량계로 한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일미만근처계로 한다.",
            ),
            (
                "보존기간은 45일 이상으로 한다.",
                "보존기간은 45일미만근처계로 한다.",
            ),
            (
                "보존기간은 44일 이하로 한다.",
                "보존기간은 45일 이하가량계로 한다.",
            ),
            (
                "보존기간은 44일 이하로 한다.",
                "보존기간은 45일 이하근처계로 한다.",
            ),
            (
                "보존기간은 46일 이상으로 한다.",
                "보존기간은 45일 이상가량계로 한다.",
            ),
            (
                "보존기간은 46일 이상으로 한다.",
                "보존기간은 45일 이상근처계로 한다.",
            ),
            (
                "보존기간은 45일 이상으로 한다.",
                "보존기간은 45일미만가량쯤계로 한다.",
            ),
            (
                "보존기간은 45일 이상으로 한다.",
                "보존기간은 45일미만근처쯤계로 한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명미만가량계로 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명미만근처계로 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명 이하가량계로 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명 이하근처계로 구성한다.",
            ),
        ] {
            assert!(
                check_pair(parent_txt, sub_txt).is_empty(),
                "miman/iha/isang hedge compound without a word/particle boundary must not be detected: {sub_txt}"
            );
        }
    }

    #[test]
    fn inv10_validnb_r10_future_exceed_spaceless_hedge_spaced_compound_and_gwa_guards() {
        let check_pair = |parent_txt: &str, sub_txt: &str| -> Vec<FindingRecord> {
            let p = mk_unit(
                CorpusKind::Law,
                1,
                "LAW-R10",
                "1",
                "2027-01-01",
                "제10조",
                None,
                parent_txt,
                Lifecycle::Future,
                "2027-01-01",
                None,
            );
            let s = mk_unit(
                CorpusKind::Law,
                2,
                "DEC-R10",
                "1",
                "2025-01-01",
                "제5조",
                None,
                sub_txt,
                Lifecycle::Live,
                "2025-01-01",
                None,
            );
            let cit = [mk_citation(s.coord.clone(), p.coord.clone(), "제10조")];
            analyze_as_of_impact(&[p, s], &cit, &[], None, date("2027-06-01"))
                .unwrap()
                .target_findings
        };

        // 1) Future adnominal `초과할`/`넘을` (`초과할 경우`, `초과할 때`, `초과할 수 있다`,
        //    `넘을 경우`) is a strict lower bound and ties against an inclusive `<= 45일`
        //    ceiling, matching the already-accepted `초과하는 경우`/`초과하면`.
        for sub_txt in [
            "보존기간은 45일을 초과할 경우 보고한다.",
            "보존기간은 45일을 초과할 때 보고한다.",
            "보존기간은 45일을 초과할 수 있다.",
            "보존기간은 45일을 넘을 경우 보고한다.",
            "보존기간은 45일 초과할 경우 보고한다.",
            "보존기간은 45일초과할 경우 보고한다.",
            "보존기간은 45일을 초과하는 경우 보고한다.",
            "보존기간은 45일을 초과하면 보고한다.",
        ] {
            assert_eq!(
                check_pair("보존기간은 45일 이하로 한다.", sub_txt).len(),
                1,
                "future adnominal exceed tie must be detected: {sub_txt}"
            );
        }
        // Negative controls: negated `초과할 수 없다`/`넘을 수 없다` stay inclusive upper
        // bounds, and a compliant `<= 46일` ceiling or `>= 46일` floor admits `> 45일`.
        for sub_txt in [
            "보존기간은 45일을 초과할 수 없다.",
            "보존기간은 45일을 넘을 수 없다.",
        ] {
            assert!(
                check_pair("보존기간은 45일 이하로 한다.", sub_txt).is_empty(),
                "negated future exceed must stay inclusive upper: {sub_txt}"
            );
            assert!(
                check_pair("보존기간은 46일 이하로 한다.", sub_txt).is_empty(),
                "negated future exceed under a compliant ceiling: {sub_txt}"
            );
        }
        for sub_txt in [
            "보존기간은 45일을 초과할 경우 보고한다.",
            "보존기간은 45일을 넘을 경우 보고한다.",
        ] {
            assert!(
                check_pair("보존기간은 46일 이하로 한다.", sub_txt).is_empty(),
                "compliant ceiling must admit future exceed: {sub_txt}"
            );
            assert_eq!(
                check_pair("보존기간은 46일 이상으로 한다.", sub_txt).len(),
                1,
                "future exceed below a floor must be detected: {sub_txt}"
            );
        }

        // 2) Standalone spaceless hedges (`12명근처로`, `46일근처로`, `12명근처의`) are
        //    fixed values like the spaced `12명 근처로`/`12명가량으로`/`12명쯤으로`, while
        //    hedge compounds without a boundary (`12명가량계로`, `12명근처계로`,
        //    `12명쯤계로`) stay rejected instead of leaking the `가` particle path.
        for (parent_txt, sub_txt) in [
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명근처로 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명 근처로 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명가량으로 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명쯤으로 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명근처의 위원으로 구성한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 46일근처로 한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 46일 근처로 한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 46일가량으로 한다.",
            ),
            (
                "위원은 20명 이상으로 구성한다.",
                "위원은 12명근처로 구성한다.",
            ),
        ] {
            assert_eq!(
                check_pair(parent_txt, sub_txt).len(),
                1,
                "standalone spaceless hedge must be a fixed value: {sub_txt}"
            );
        }
        for (parent_txt, sub_txt) in [
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명가량계로 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명근처계로 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명쯤계로 구성한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 46일가량계로 한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 46일근처계로 한다.",
            ),
            (
                "위원은 12명 이하로 구성한다.",
                "위원은 12명근처로 구성한다.",
            ),
            (
                "위원은 13명 이하로 구성한다.",
                "위원은 12명근처로 구성한다.",
            ),
        ] {
            assert!(
                check_pair(parent_txt, sub_txt).is_empty(),
                "hedge compound without a word/particle boundary or compliant value must not be detected: {sub_txt}"
            );
        }

        // 3) Spaced `초과` compound nouns (`45일 초과임대`, `초과시간`, `초과함수`, and the
        //    minutes path `45분 초과시간`) are rejected like the spaceless forms instead of
        //    leaking as fixed values against a tighter ceiling or floor.
        for (parent_txt, sub_txt) in [
            (
                "보존기간은 44일 이하로 한다.",
                "보존기간은 45일 초과임대로 한다.",
            ),
            (
                "보존기간은 44일 이하로 한다.",
                "보존기간은 45일 초과시간으로 한다.",
            ),
            (
                "보존기간은 44일 이하로 한다.",
                "보존기간은 45일 초과함수로 한다.",
            ),
            (
                "보존기간은 44일 이하로 한다.",
                "보존기간은 45일초과임대로 한다.",
            ),
            (
                "보존기간은 44일 이하로 한다.",
                "보존기간은 45일 초과임대로 산정한다.",
            ),
            (
                "보존기간은 46일 이상으로 한다.",
                "보존기간은 45일 초과임대로 한다.",
            ),
            (
                "보존기간은 46일 이상으로 한다.",
                "보존기간은 45일 초과시간으로 한다.",
            ),
            (
                "보존기간은 46일 이상으로 한다.",
                "보존기간은 45일 초과함수로 한다.",
            ),
            (
                "대기시간은 44분 이하로 한다.",
                "대기시간은 45분 초과시간으로 산정한다.",
            ),
            (
                "대기시간은 45분 이하로 한다.",
                "대기시간은 45분 초과시간을 산정한다.",
            ),
        ] {
            assert!(
                check_pair(parent_txt, sub_txt).is_empty(),
                "spaced/attached chogwa compound noun must stay rejected: {sub_txt}"
            );
        }
        // Positive controls: real spaced `초과` bounds still detect.
        for (parent_txt, sub_txt) in [
            (
                "보존기간은 44일 이하로 한다.",
                "보존기간은 45일 초과로 한다.",
            ),
            ("보존기간은 44일 이하로 한다.", "보존기간은 45일 초과 한다."),
            ("보존기간은 44일 이하로 한다.", "보존기간은 45일 초과."),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과임이 확인되면 보고한다.",
            ),
            (
                "대기시간은 44분 이하로 한다.",
                "대기시간은 45분 초과로 한다.",
            ),
            (
                "대기시간은 45분 이하로 한다.",
                "대기시간은 45분초과시 보고한다.",
            ),
        ] {
            assert_eq!(
                check_pair(parent_txt, sub_txt).len(),
                1,
                "real chogwa bound control must remain detected: {sub_txt}"
            );
        }

        // 4) Nominal `초과임`/`초과함` + connective particle `과` (`초과임과 동시에`,
        //    `초과함과 동시에`, spaced or attached) is a strict lower bound.
        for sub_txt in [
            "보존기간은 45일초과임과 동시에 보고한다.",
            "보존기간은 45일 초과임과 동시에 보고한다.",
            "보존기간은 45일초과함과 동시에 보고한다.",
            "보존기간은 45일 초과함과 동시에 보고한다.",
        ] {
            assert_eq!(
                check_pair("보존기간은 45일 이하로 한다.", sub_txt).len(),
                1,
                "chogwa-im/ham + 과 particle tie must be detected: {sub_txt}"
            );
        }
        assert_eq!(
            check_pair(
                "위원은 10명 이하로 구성한다.",
                "위원은 12명초과임과 동시에 보고한다."
            )
            .len(),
            1,
            "count path chogwa-im + 과 tie must be detected"
        );
        // Negative controls: a compliant `<= 46일` ceiling admits `> 45일`.
        for sub_txt in [
            "보존기간은 45일초과임과 동시에 보고한다.",
            "보존기간은 45일 초과함과 동시에 보고한다.",
        ] {
            assert!(
                check_pair("보존기간은 46일 이하로 한다.", sub_txt).is_empty(),
                "compliant ceiling must admit chogwa-im/ham + 과: {sub_txt}"
            );
        }
    }

    #[test]
    fn inv10_validnb_r11_past_exceed_hal_compound_remote_negation_wa_jocha_and_spaced_hedge_guards()
    {
        let check_pair = |parent_txt: &str, sub_txt: &str| -> Vec<FindingRecord> {
            let p = mk_unit(
                CorpusKind::Law,
                1,
                "LAW-R11",
                "1",
                "2027-01-01",
                "제10조",
                None,
                parent_txt,
                Lifecycle::Future,
                "2027-01-01",
                None,
            );
            let s = mk_unit(
                CorpusKind::Law,
                2,
                "DEC-R11",
                "1",
                "2025-01-01",
                "제5조",
                None,
                sub_txt,
                Lifecycle::Live,
                "2025-01-01",
                None,
            );
            let cit = [mk_citation(s.coord.clone(), p.coord.clone(), "제10조")];
            analyze_as_of_impact(&[p, s], &cit, &[], None, date("2027-06-01"))
                .unwrap()
                .target_findings
        };

        // 1) Past adnominal `초과한`/`넘은`, completed `초과했-`/`넘었-`, and `넘게`
        //    exceed clauses are strict lower bounds: at the tie value they invert a
        //    `<= 45일` ceiling, matching `초과하였을 경우`/`초과하게 될 경우`/`초과할 경우`.
        for sub_txt in [
            "보존기간은 45일을 초과한 경우 보고한다.",
            "보존기간은 45일을 넘은 경우 보고한다.",
            "보존기간은 45일을 초과했을 경우 보고한다.",
            "보존기간은 45일을 넘었을 경우 보고한다.",
            "보존기간은 45일을 넘게 될 경우 보고한다.",
            "보존기간은 45일을 초과한경우 보고한다.",
            "보존기간은 45일을 초과했다.",
            "보존기간은 45일을 넘었다.",
            "보존기간은 45일을 넘게 된다.",
            "보존기간은 45일을 초과하였을 경우 보고한다.",
            "보존기간은 45일을 초과하게 될 경우 보고한다.",
        ] {
            assert_eq!(
                check_pair("보존기간은 45일 이하로 한다.", sub_txt).len(),
                1,
                "past/completed/future exceed tie must be detected: {sub_txt}"
            );
        }
        // Negative controls: a `<= 46일` ceiling admits `> 45일`, while a `>= 46일`
        // floor is violated by `> 45일`; `초과한도`/`초과한계` are compound nouns.
        for sub_txt in [
            "보존기간은 45일을 초과한 경우 보고한다.",
            "보존기간은 45일을 초과했을 경우 보고한다.",
            "보존기간은 45일을 넘게 될 경우 보고한다.",
        ] {
            assert!(
                check_pair("보존기간은 46일 이하로 한다.", sub_txt).is_empty(),
                "compliant ceiling must admit past exceed form: {sub_txt}"
            );
            assert_eq!(
                check_pair("보존기간은 46일 이상으로 한다.", sub_txt).len(),
                1,
                "past exceed form below a floor must be detected: {sub_txt}"
            );
        }
        for sub_txt in [
            "보존기간은 45일 초과한도로 한다.",
            "보존기간은 45일 초과한계로 한다.",
        ] {
            assert!(
                check_pair("보존기간은 45일 이하로 한다.", sub_txt).is_empty(),
                "chogwa-han compound noun must stay a fixed value: {sub_txt}"
            );
        }

        // 2) `초과할` before compound nouns (`초과할인`, `초과할부`) is not a strict lower
        //    bound, on the day, minutes, and currency paths alike.
        for (parent_txt, sub_txt) in [
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과할인으로 한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일 초과할부로 한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일을 초과할인으로 산정한다.",
            ),
            (
                "대기시간은 45분 이하로 한다.",
                "대기시간은 45분 초과할인으로 산정한다.",
            ),
            (
                "예산은 45만원 이하로 한다.",
                "예산은 45만원 초과할인으로 산정한다.",
            ),
        ] {
            assert!(
                check_pair(parent_txt, sub_txt).is_empty(),
                "chogwa-hal compound noun must not be a strict lower bound: {sub_txt}"
            );
        }
        assert_eq!(
            check_pair(
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일을 초과할 경우 보고한다."
            )
            .len(),
            1,
            "real chogwa-hal control must remain detected"
        );

        // 3) A negation in a later predicate after a clause boundary (`경우`) does not
        //    turn the exceed clause into an inclusive upper bound.
        for sub_txt in [
            "보존기간은 45일을 초과할 경우 보고할 수 없다.",
            "보존기간은 45일을 초과하는 경우 보고할 수 없다.",
            "보존기간은 45일을 넘을 경우 보고하지 않는다.",
            "보존기간은 45일을 초과한 경우 보고할 수 없다.",
        ] {
            assert_eq!(
                check_pair("보존기간은 45일 이하로 한다.", sub_txt).len(),
                1,
                "remote negation in a later predicate must not flip the exceed bound: {sub_txt}"
            );
        }
        // Controls: a negation attached to the exceed predicate stays an inclusive upper
        // bound (`≤ 45일`), so it complies with a `<= 45일` ceiling.
        for sub_txt in [
            "보존기간은 45일을 초과할 수 없다.",
            "보존기간은 45일을 넘을 수 없다.",
            "보존기간은 45일을 초과하면 안 된다.",
            "보존기간은 45일을 초과하지 않는다.",
            "보존기간은 45일을 초과할 수 없도록 한다.",
        ] {
            assert!(
                check_pair("보존기간은 45일 이하로 한다.", sub_txt).is_empty(),
                "attached negation must remain an inclusive upper bound: {sub_txt}"
            );
        }

        // 4) Boundary particles `와` (vowel-final counterpart of `과`) and `조차` after a
        //    hedge/nominal close the word so the quantity stays a fixed value.
        for (parent_txt, sub_txt) in [
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명정도와 같이 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명근처와 같이 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명내외와 같이 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명쯤조차 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명정도조차 구성한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 46일근처와 같이 한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일초과임조차 허용한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 45일초과함조차 허용한다.",
            ),
        ] {
            assert_eq!(
                check_pair(parent_txt, sub_txt).len(),
                1,
                "와/조차 particle boundary must keep the fixed value: {sub_txt}"
            );
        }
        for (parent_txt, sub_txt) in [
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명가량과 같이 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명안팎과 같이 구성한다.",
            ),
        ] {
            assert_eq!(
                check_pair(parent_txt, sub_txt).len(),
                1,
                "과 particle control must remain a fixed value: {sub_txt}"
            );
        }

        // 5) Spaced standalone hedge compounds (`12명 가량계로`, `12명 근처계로`,
        //    `12명 정도계로`, `46일 가량계로`) are rejected like their spaceless forms,
        //    while a real spaced hedge (`12명 가량으로`) stays a fixed value.
        for (parent_txt, sub_txt) in [
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명 가량계로 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명 근처계로 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명 정도계로 구성한다.",
            ),
            (
                "보존기간은 45일 이하로 한다.",
                "보존기간은 46일 가량계로 한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명정도계로 구성한다.",
            ),
        ] {
            assert!(
                check_pair(parent_txt, sub_txt).is_empty(),
                "spaced hedge compound must stay rejected: {sub_txt}"
            );
        }
        for (parent_txt, sub_txt) in [
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명 가량으로 구성한다.",
            ),
            (
                "위원은 10명 이하로 구성한다.",
                "위원은 12명 정도로 구성한다.",
            ),
        ] {
            assert_eq!(
                check_pair(parent_txt, sub_txt).len(),
                1,
                "real spaced hedge must remain a fixed value: {sub_txt}"
            );
        }

        // 6) Other unit paths (minutes, months, currency, ratio) reject the same
        //    hedge compounds and polarity compounds instead of leaking fixed values.
        for (parent_txt, sub_txt) in [
            (
                "대기시간은 45분 이하로 한다.",
                "대기시간은 46분가량계로 산정한다.",
            ),
            (
                "대기시간은 45분 이하로 한다.",
                "대기시간은 46분근처계로 산정한다.",
            ),
            (
                "대기시간은 45분 이하로 한다.",
                "대기시간은 46분쯤계로 산정한다.",
            ),
            (
                "대기시간은 45분 이하로 한다.",
                "대기시간은 46분정도계로 산정한다.",
            ),
            (
                "보존기간은 12개월 이하로 한다.",
                "보존기간은 13개월가량계로 한다.",
            ),
            (
                "보존기간은 12개월 이하로 한다.",
                "보존기간은 13개월근처계로 한다.",
            ),
            ("예산은 45만원 이하로 한다.", "예산은 46만원가량계로 한다."),
            (
                "지원율은 50퍼센트 이하로 한다.",
                "지원율은 60퍼센트가량계로 한다.",
            ),
            (
                "예산은 44만원 이하로 한다.",
                "예산은 45만원 초과임대로 한다.",
            ),
            (
                "예산은 44만원 이하로 한다.",
                "예산은 45만원 미만족으로 한다.",
            ),
            (
                "예산은 45만원 이하로 한다.",
                "예산은 46만원 이하가량계로 한다.",
            ),
            (
                "보존기간은 12개월 이하로 한다.",
                "보존기간은 13개월 초과시간으로 한다.",
            ),
            (
                "보존기간은 14개월 이상으로 한다.",
                "보존기간은 13개월 이상쯤계로 한다.",
            ),
            (
                "지원율은 50퍼센트 이하로 한다.",
                "지원율은 60퍼센트 초과함수로 한다.",
            ),
            ("예산은 45만원 이하로 한다.", "예산은 46만원 가량계로 한다."),
        ] {
            assert!(
                check_pair(parent_txt, sub_txt).is_empty(),
                "cross-unit hedge/polarity compound must stay rejected: {sub_txt}"
            );
        }
        for (parent_txt, sub_txt) in [
            (
                "대기시간은 45분 이하로 한다.",
                "대기시간은 46분가량으로 산정한다.",
            ),
            (
                "보존기간은 12개월 이하로 한다.",
                "보존기간은 13개월가량으로 한다.",
            ),
            ("예산은 45만원 이하로 한다.", "예산은 46만원가량으로 한다."),
            (
                "지원율은 50퍼센트 이하로 한다.",
                "지원율은 60퍼센트가량으로 한다.",
            ),
            ("예산은 44만원 이하로 한다.", "예산은 45만원 초과로 한다."),
            (
                "보존기간은 12개월 이하로 한다.",
                "보존기간은 12개월 초과로 한다.",
            ),
        ] {
            assert_eq!(
                check_pair(parent_txt, sub_txt).len(),
                1,
                "cross-unit real bound/hedge control must remain detected: {sub_txt}"
            );
        }
    }
}
