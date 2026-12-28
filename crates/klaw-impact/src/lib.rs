//! M4 Phase 1: Counterfactual legislative patch applicator and impact analyzer.
//!
//! Deterministically applies `klaw_spec::LegislativePatch` operations to a baseline
//! corpus of `klaw_spec::AstUnit`s while preserving provenance (`INV-02`), then
//! evaluates blast-radius findings (`M4-DANGLING-CITATION`, `M4-ORPHAN-DELEGATION`,
//! `M4-UNRESOLVED-NEW-REF`, `M4-SPAN-MISMATCH`) with content-addressed, byte-identical
//! deterministic replay (`INV-04`).

pub mod apply;
pub mod asof;
pub mod asof_impact;
pub mod impact;

use std::cmp::Ordering;
use std::ops::Deref;

use klaw_spec::{CorpusKind, DocUid, FindingGrade, FindingRecord, RecordId, UnitCoord};
use serde::{Deserialize, Serialize};

pub use apply::{apply_legislative_patch, PatchApplyError, PatchedCorpus};
pub use asof::{project_as_of, AsOfError, AsOfProjection};
pub use asof_impact::{
    analyze_as_of_impact, evaluate_projected_snapshot, AsOfImpactReport, RULE_M3_DELEGATION_GAP,
    RULE_M3_LIMIT_INVERSION, RULE_M3_ORPHAN_CITATION,
};
pub use impact::{
    analyze_impact, ImpactReport, RULE_DANGLING_CITATION, RULE_ORPHAN_DELEGATION,
    RULE_SPAN_MISMATCH, RULE_UNRESOLVED_NEW_REF,
};

/// Canonical total-ordering wrapper around `klaw_spec::UnitCoord` for deterministic
/// `BTreeSet` / `BTreeMap` storage and replay (`INV-04`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OrdUnitCoord(pub UnitCoord);

type CoordSortKey<'a> = (
    u8,
    &'a str,
    &'a str,
    klaw_spec::CalendarDate,
    &'a str,
    Option<u32>,
    Option<&'a str>,
    Option<&'a str>,
);

impl OrdUnitCoord {
    pub fn into_inner(self) -> UnitCoord {
        self.0
    }

    fn corpus_rank(kind: CorpusKind) -> u8 {
        match kind {
            CorpusKind::Law => 0,
            CorpusKind::AdminRule => 1,
            CorpusKind::LocalOrdinance => 2,
            CorpusKind::Precedent => 3,
            CorpusKind::ConstitutionalDecision => 4,
            CorpusKind::Interpretation => 5,
            CorpusKind::Bill => 6,
            CorpusKind::Treaty => 7,
        }
    }

    fn sort_key(&self) -> CoordSortKey<'_> {
        let UnitCoord(doc, art, para, item, sub) = &self.0;
        (
            Self::corpus_rank(doc.corpus),
            doc.raw_id.as_str(),
            doc.mst.as_str(),
            doc.eff_date,
            art.as_str(),
            *para,
            item.as_deref(),
            sub.as_deref(),
        )
    }
}

impl From<UnitCoord> for OrdUnitCoord {
    fn from(coord: UnitCoord) -> Self {
        Self(coord)
    }
}

impl Deref for OrdUnitCoord {
    type Target = UnitCoord;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl PartialOrd for OrdUnitCoord {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OrdUnitCoord {
    fn cmp(&self, other: &Self) -> Ordering {
        self.sort_key().cmp(&other.sort_key())
    }
}

pub(crate) fn format_coord(coord: &UnitCoord) -> String {
    let UnitCoord(DocUid { raw_id, .. }, art, para, item, sub) = coord;
    let mut out = format!("{raw_id}:{art}");
    if let Some(p) = para {
        out.push_str(&format!(" 제{p}항"));
    }
    if let Some(i) = item {
        out.push_str(&format!(" 제{i}호"));
    }
    if let Some(s) = sub {
        out.push_str(&format!(" {s}목"));
    }
    out
}

#[derive(Serialize)]
struct CanonicalFindingPayload<'a> {
    rule_id: &'a str,
    grade: FindingGrade,
    primary_coord: &'a UnitCoord,
    related_coords: &'a [UnitCoord],
    summary: &'a str,
}

/// Constructs a content-addressed `FindingRecord` with deterministically sorted `related_coords`.
pub(crate) fn make_finding(
    rule_id: &str,
    grade: FindingGrade,
    primary_coord: UnitCoord,
    mut related_coords: Vec<UnitCoord>,
    summary: String,
) -> FindingRecord {
    related_coords.sort_by_key(|a| OrdUnitCoord(a.clone()));
    related_coords.dedup();

    let payload = CanonicalFindingPayload {
        rule_id,
        grade,
        primary_coord: &primary_coord,
        related_coords: &related_coords,
        summary: &summary,
    };
    let id = RecordId::from_canonical_json(&payload)
        .expect("FindingRecord canonical JSON serialization must not fail");

    FindingRecord {
        id,
        rule_id: rule_id.to_string(),
        grade,
        primary_coord,
        related_coords,
        summary,
    }
}

/// Deterministic sort order for `FindingRecord` collections (`INV-04`).
pub(crate) fn sort_findings(findings: &mut Vec<FindingRecord>) {
    findings.sort_by(|a, b| {
        a.rule_id
            .cmp(&b.rule_id)
            .then_with(|| {
                OrdUnitCoord(a.primary_coord.clone()).cmp(&OrdUnitCoord(b.primary_coord.clone()))
            })
            .then_with(|| a.id.0.cmp(&b.id.0))
    });
    findings.dedup_by(|a, b| a.id == b.id);
}
