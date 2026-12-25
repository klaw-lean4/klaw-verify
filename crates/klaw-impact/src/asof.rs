//! M3 Phase 1: as-of projection of a current ⊕ upcoming corpus.
//!
//! Given AST units drawn from the current (`eflaw_current`) and upcoming
//! (`eflaw_upcoming`) snapshots of the same laws, [`project_as_of`] selects,
//! for each logical unit coordinate, the single version in force on a fixed
//! calendar date. This is the minimal unit of the M3 virtual snapshot
//! (`current ⊕ upcoming`): downstream orphan-citation / delegation-gap /
//! limit-inversion checks run against the projected corpus instead of a
//! snapshot-relative one.
//!
//! Selection semantics (deterministic, `INV-06`):
//!
//! - The validity window is authoritative: a unit is a candidate iff
//!   `valid_window.from <= as_of < valid_window.to` (`to = None` is
//!   open-ended). The lower bound is inclusive (a unit is in force on its
//!   effective date) and the upper bound exclusive (a unit deleted or
//!   superseded effective `to` is no longer in force that day), matching how
//!   [`crate::apply_legislative_patch`] stamps `from`/`to`.
//! - `Lifecycle` is a snapshot-relative label, not the authority: a
//!   `Future` unit becomes the projected version once `as_of` reaches its
//!   `from`, and a `Deleted`/`Expired` unit is still the projected version
//!   for dates inside its window. The one exception is a
//!   `Deleted`/`Expired` unit with `to = None`: its end date is unknown, so
//!   it can never be claimed in force and is counted separately instead of
//!   silently included or dropped (`INV-03`, `INV-05`).
//! - When several candidates share a logical coordinate (the current and
//!   upcoming versions of the same article), the winner is the maximum
//!   under a total, input-order-independent key: latest
//!   `valid_window.from`, then document effective date, then `mst`, then
//!   `valid_window.to` (open-ended last, i.e. greatest), lifecycle rank
//!   (`Live` > `Future` > `Deleted` > `Expired`), heading, text, document
//!   role rank (`PrimaryNorm` greatest), hierarchy level, and the envelope
//!   flags (`norm_semantic_enabled`, then non-skeleton). The key covers
//!   every field that can differ between candidates sharing a logical
//!   coordinate, so two candidates tie only if they are identical and
//!   input order never affects the result. Losers are counted as
//!   `shadowed`, not silently discarded.
//! - Projected units keep their original envelope untouched (`INV-04`);
//!   projection is a selection, not a rewrite.

use std::collections::BTreeMap;

use klaw_spec::{AstUnit, CalendarDate, CorpusKind, DocRole, Lifecycle};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::OrdUnitCoord;

/// Errors returned when an as-of projection cannot be formed.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum AsOfError {
    /// Projecting an empty corpus would vacuously "succeed" (`INV-03`).
    #[error("cannot project an empty corpus as of {0:?}")]
    EmptyInput(CalendarDate),
}

/// Result of projecting a current ⊕ upcoming corpus onto a fixed date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsOfProjection {
    /// The fixed date this projection is valid for.
    pub as_of: CalendarDate,
    /// Units in force on `as_of`, in canonical coordinate order.
    pub units: Vec<AstUnit>,
    /// Total input units considered.
    pub input_count: usize,
    /// Candidates superseded by a later version of the same logical unit.
    pub shadowed_count: usize,
    /// Units whose validity starts after `as_of`.
    pub not_yet_effective_count: usize,
    /// Units whose validity ended on or before `as_of`.
    pub expired_count: usize,
    /// `Deleted`/`Expired` units with no recorded end date; never projected.
    pub indeterminate_end_count: usize,
}

impl AsOfProjection {
    /// Looks up a projected unit by logical coordinate parts.
    pub fn get(&self, raw_id: &str, art: &str) -> Option<&AstUnit> {
        self.units
            .iter()
            .find(|u| u.coord.0.raw_id == raw_id && u.coord.1 == art)
    }
}

type LogicalKey = (
    u8,
    String,
    String,
    Option<u32>,
    Option<String>,
    Option<String>,
);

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

fn logical_key(unit: &AstUnit) -> LogicalKey {
    let klaw_spec::UnitCoord(doc, art, para, item, sub) = &unit.coord;
    (
        corpus_rank(doc.corpus),
        doc.raw_id.clone(),
        art.clone(),
        *para,
        item.clone(),
        sub.clone(),
    )
}

fn lifecycle_rank(lifecycle: Lifecycle) -> u8 {
    match lifecycle {
        Lifecycle::Live => 3,
        Lifecycle::Future => 2,
        Lifecycle::Deleted => 1,
        Lifecycle::Expired => 0,
    }
}

fn doc_role_rank(role: DocRole) -> u8 {
    match role {
        DocRole::PrimaryNorm => 4,
        DocRole::CaseRuling => 3,
        DocRole::AuxComparison => 2,
        DocRole::HistoricalEdition => 1,
        DocRole::EnglishTranslation => 0,
    }
}

/// Total winner key for candidates sharing a logical coordinate.
///
/// Every `AstUnit` field not already fixed by the logical key appears
/// here, so equal keys imply identical units; a strict `>` comparison
/// therefore never lets input order decide between distinct candidates
/// (`INV-06`). `valid_window.to = None` (open-ended) ranks above any
/// recorded end date.
fn winner_rank(
    unit: &AstUnit,
) -> (
    CalendarDate,
    CalendarDate,
    &str,
    (bool, Option<CalendarDate>),
    u8,
    Option<&str>,
    &str,
    u8,
    u8,
    bool,
    bool,
) {
    let envelope = &unit.envelope;
    (
        envelope.valid_window.from,
        unit.coord.0.eff_date,
        unit.coord.0.mst.as_str(),
        (envelope.valid_window.to.is_none(), envelope.valid_window.to),
        lifecycle_rank(envelope.lifecycle),
        unit.heading.as_deref(),
        unit.text.as_str(),
        doc_role_rank(envelope.doc_role),
        envelope.hierarchy_level,
        envelope.norm_semantic_enabled,
        !envelope.is_context_skeleton,
    )
}

/// Projects `units` (current and upcoming versions mixed) onto `as_of`.
pub fn project_as_of(units: &[AstUnit], as_of: CalendarDate) -> Result<AsOfProjection, AsOfError> {
    if units.is_empty() {
        return Err(AsOfError::EmptyInput(as_of));
    }

    let mut winners: BTreeMap<LogicalKey, AstUnit> = BTreeMap::new();
    let mut shadowed_count = 0usize;
    let mut not_yet_effective_count = 0usize;
    let mut expired_count = 0usize;
    let mut indeterminate_end_count = 0usize;

    for unit in units {
        let window = &unit.envelope.valid_window;
        if window.from > as_of {
            not_yet_effective_count += 1;
            continue;
        }
        match window.to {
            Some(to) if as_of >= to => {
                expired_count += 1;
                continue;
            }
            None if matches!(
                unit.envelope.lifecycle,
                Lifecycle::Deleted | Lifecycle::Expired
            ) =>
            {
                indeterminate_end_count += 1;
                continue;
            }
            _ => {}
        }

        let key = logical_key(unit);
        match winners.get(&key) {
            None => {
                winners.insert(key, unit.clone());
            }
            Some(existing) => {
                shadowed_count += 1;
                if winner_rank(unit) > winner_rank(existing) {
                    winners.insert(key, unit.clone());
                }
            }
        }
    }

    let mut projected: Vec<AstUnit> = winners.into_values().collect();
    projected.sort_by_key(|u| OrdUnitCoord(u.coord.clone()));

    Ok(AsOfProjection {
        as_of,
        units: projected,
        input_count: units.len(),
        shadowed_count,
        not_yet_effective_count,
        expired_count,
        indeterminate_end_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use klaw_spec::{DocRole, DocUid, ScopeEnvelope, UnitCoord, ValidWindow};

    fn date(s: &str) -> CalendarDate {
        CalendarDate::parse(s).unwrap()
    }

    fn unit(
        raw_id: &str,
        art: &str,
        text: &str,
        lifecycle: Lifecycle,
        from: &str,
        to: Option<&str>,
    ) -> AstUnit {
        AstUnit {
            coord: UnitCoord(
                DocUid {
                    corpus: CorpusKind::Law,
                    raw_id: raw_id.to_string(),
                    mst: format!("MST-{raw_id}-{from}"),
                    eff_date: date(from),
                },
                art.to_string(),
                None,
                None,
                None,
            ),
            heading: Some(art.to_string()),
            text: text.to_string(),
            envelope: ScopeEnvelope {
                lifecycle,
                doc_role: DocRole::PrimaryNorm,
                hierarchy_level: 1,
                norm_semantic_enabled: true,
                is_context_skeleton: false,
                valid_window: ValidWindow {
                    from: date(from),
                    to: to.map(date),
                },
            },
        }
    }

    fn current_and_upcoming() -> Vec<AstUnit> {
        vec![
            unit(
                "LAW-A",
                "제10조",
                "현행 제10조",
                Lifecycle::Live,
                "2025-01-01",
                None,
            ),
            unit(
                "LAW-A",
                "제10조",
                "시행예정 제10조",
                Lifecycle::Future,
                "2027-01-01",
                None,
            ),
            unit(
                "LAW-B",
                "제3조",
                "현행 제3조",
                Lifecycle::Live,
                "2025-01-01",
                None,
            ),
        ]
    }

    #[test]
    fn positive_current_selected_before_upcoming_effective() {
        let p = project_as_of(&current_and_upcoming(), date("2026-12-31")).unwrap();
        assert_eq!(p.units.len(), 2);
        assert_eq!(p.get("LAW-A", "제10조").unwrap().text, "현행 제10조");
        assert_eq!(p.not_yet_effective_count, 1);
        assert_eq!(p.shadowed_count, 0);
    }

    #[test]
    fn positive_upcoming_wins_on_effective_date() {
        // Boundary: `from` is inclusive, so the upcoming version is in
        // force on its effective date and shadows the current version.
        let p = project_as_of(&current_and_upcoming(), date("2027-01-01")).unwrap();
        assert_eq!(p.units.len(), 2);
        assert_eq!(p.get("LAW-A", "제10조").unwrap().text, "시행예정 제10조");
        assert_eq!(p.shadowed_count, 1);
        assert_eq!(p.not_yet_effective_count, 0);
    }

    #[test]
    fn negative_deleted_unit_excluded_on_and_after_deletion_date() {
        let units = vec![unit(
            "LAW-A",
            "제10조",
            "삭제 예정 제10조",
            Lifecycle::Deleted,
            "2025-01-01",
            Some("2027-01-01"),
        )];
        // Inside the window the unit was still in force.
        let before = project_as_of(&units, date("2026-12-31")).unwrap();
        assert_eq!(before.units.len(), 1);
        // `to` is exclusive: gone on the deletion effective date.
        let on = project_as_of(&units, date("2027-01-01")).unwrap();
        assert_eq!(on.units.len(), 0);
        assert_eq!(on.expired_count, 1);
    }

    #[test]
    fn negative_deleted_without_end_date_never_projected() {
        let units = vec![unit(
            "LAW-A",
            "제10조",
            "종료일 불명 삭제 조문",
            Lifecycle::Deleted,
            "2025-01-01",
            None,
        )];
        let p = project_as_of(&units, date("2026-01-01")).unwrap();
        assert_eq!(p.units.len(), 0);
        assert_eq!(p.indeterminate_end_count, 1);
    }

    #[test]
    fn negative_empty_input_is_an_error_not_vacuous_success() {
        assert_eq!(
            project_as_of(&[], date("2027-01-01")),
            Err(AsOfError::EmptyInput(date("2027-01-01")))
        );
    }

    #[test]
    fn negative_same_rank_tie_does_not_depend_on_input_order() {
        // INV-10 negative control for the glimmer counterexample: both
        // units share valid_window.from, eff_date and mst (the helper
        // derives mst/eff_date from raw_id/from) and differ only in text,
        // so a (from, eff_date, mst)-only strict-> comparison would keep
        // whichever came first. The extended key must pick the same
        // winner in both orders.
        let a = unit(
            "LAW-A",
            "제10조",
            "가 본문",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let b = unit(
            "LAW-A",
            "제10조",
            "나 본문",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        assert_eq!(a.coord.0.mst, b.coord.0.mst);
        assert_eq!(a.coord.0.eff_date, b.coord.0.eff_date);
        assert_eq!(a.envelope.valid_window.from, b.envelope.valid_window.from);
        let forward = project_as_of(&[a.clone(), b.clone()], date("2026-01-01")).unwrap();
        let reversed = project_as_of(&[b, a], date("2026-01-01")).unwrap();
        assert_eq!(forward, reversed);
        assert_eq!(forward.units.len(), 1);
        assert_eq!(forward.units[0].text, "나 본문");
        assert_eq!(forward.shadowed_count, 1);
        assert_eq!(reversed.shadowed_count, 1);
    }

    #[test]
    fn deterministic_regardless_of_input_order() {
        let forward = current_and_upcoming();
        let mut reversed = forward.clone();
        reversed.reverse();
        let a = project_as_of(&forward, date("2027-06-01")).unwrap();
        let b = project_as_of(&reversed, date("2027-06-01")).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.input_count, 3);
    }
}
