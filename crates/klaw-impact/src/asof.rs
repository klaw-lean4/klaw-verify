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
//! - The validity window is authoritative: a unit is active on `as_of` iff
//!   `valid_window.from <= as_of < valid_window.to` (`to = None` is
//!   open-ended). The lower bound is inclusive and the upper bound exclusive,
//!   matching how [`crate::apply_legislative_patch`] stamps `from`/`to`.
//! - `Lifecycle` is a snapshot-relative label, not the authority: a `Future`
//!   unit becomes the projected version once `as_of` reaches its `from`, and a
//!   `Deleted`/`Expired` unit with a bounded `[from, to)` window is still the
//!   projected version inside its window. An active `Deleted`/`Expired` unit
//!   with `to = None` (`from <= as_of`) acts as a repeal tombstone: it still
//!   competes at its coordinate (and shadows older open-ended sub-units beneath
//!   it) so an upcoming repeal hides the prior `Live` version, and is then
//!   excluded from `units` into `indeterminate_end_count` (`INV-03`, `INV-05`).
//! - Full-document edition supersession: MOLEG `eflaw_current` and
//!   `eflaw_upcoming` snapshots carry open-ended (`to = None`) units per
//!   edition `(eff_date, mst)` and omit sub-units/articles removed in a newer
//!   rewrite. An open-ended (`to = None`) unit from an older edition of
//!   `(corpus, raw_id)` is shadowed once a strictly newer edition has either
//!   taken effect on that article (`from <= as_of`) or taken full document
//!   effect (`doc.eff_date <= as_of` with at least one effective unit) without
//!   deferring that article past `as_of`.
//! - Tie-breaking across candidates sharing a logical coordinate uses a total,
//!   input-order-independent key covering every `AstUnit` field (`INV-06`), and
//!   projected units keep their original envelope untouched (`INV-04`).

use std::collections::{BTreeMap, BTreeSet};

use klaw_spec::{AstUnit, CalendarDate, CorpusKind, DocRole, Lifecycle, UnitCoord};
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
    /// Candidates superseded by a later version or newer active edition.
    pub shadowed_count: usize,
    /// Units whose validity starts after `as_of`.
    pub not_yet_effective_count: usize,
    /// Units whose validity ended on or before `as_of`.
    pub expired_count: usize,
    /// Active `Deleted`/`Expired` tombstone winners with no recorded end date; never projected.
    pub indeterminate_end_count: usize,
}

impl AsOfProjection {
    /// Looks up a projected unit by all six logical coordinate parts
    /// `(corpus, raw_id, art, para, item, sub)`, independent of edition `mst`/`eff_date`.
    pub fn get_unit(
        &self,
        corpus: CorpusKind,
        raw_id: &str,
        art: &str,
        para: Option<u32>,
        item: Option<&str>,
        sub: Option<&str>,
    ) -> Option<&AstUnit> {
        self.units.iter().find(|u| {
            let UnitCoord(doc, u_art, u_para, u_item, u_sub) = &u.coord;
            doc.corpus == corpus
                && doc.raw_id == raw_id
                && u_art == art
                && *u_para == para
                && u_item.as_deref() == item
                && u_sub.as_deref() == sub
        })
    }

    /// Looks up the projected unit at the logical coordinate of `coord`
    /// (ignoring `coord.0.mst` and `coord.0.eff_date`).
    pub fn get_by_coord(&self, coord: &UnitCoord) -> Option<&AstUnit> {
        let UnitCoord(doc, art, para, item, sub) = coord;
        self.get_unit(
            doc.corpus,
            &doc.raw_id,
            art,
            *para,
            item.as_deref(),
            sub.as_deref(),
        )
    }

    /// Convenience lookup for a unique root article unit (`para/item/sub == None`)
    /// matching `(raw_id, art)`. Returns `None` when the article is decomposed into
    /// sub-units or when multiple corpora share `raw_id`.
    pub fn get(&self, raw_id: &str, art: &str) -> Option<&AstUnit> {
        let mut matches = self.units.iter().filter(|u| {
            let UnitCoord(doc, u_art, u_para, u_item, u_sub) = &u.coord;
            doc.raw_id == raw_id
                && u_art == art
                && u_para.is_none()
                && u_item.is_none()
                && u_sub.is_none()
        });
        let first = matches.next()?;
        if matches.next().is_some() {
            None
        } else {
            Some(first)
        }
    }
}

type DocKey = (u8, String);
type EditionKey = (CalendarDate, String);
type LogicalKey = (
    u8,
    String,
    String,
    Option<u32>,
    Option<String>,
    Option<String>,
);

#[derive(Default)]
struct EditionActivity {
    has_effective_unit: bool,
    effective_arts: BTreeSet<String>,
    future_arts: BTreeSet<String>,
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

fn doc_key(unit: &AstUnit) -> DocKey {
    let doc = &unit.coord.0;
    (corpus_rank(doc.corpus), doc.raw_id.clone())
}

fn edition_key(unit: &AstUnit) -> EditionKey {
    let doc = &unit.coord.0;
    (doc.eff_date, doc.mst.clone())
}

fn logical_key(unit: &AstUnit) -> LogicalKey {
    let UnitCoord(doc, art, para, item, sub) = &unit.coord;
    (
        corpus_rank(doc.corpus),
        doc.raw_id.clone(),
        art.clone(),
        *para,
        item.clone(),
        sub.clone(),
    )
}

fn is_indeterminate_tombstone(unit: &AstUnit) -> bool {
    unit.envelope.valid_window.to.is_none()
        && matches!(
            unit.envelope.lifecycle,
            Lifecycle::Deleted | Lifecycle::Expired
        )
}

fn is_strict_subcoord_of(ancestor: &LogicalKey, child: &LogicalKey) -> bool {
    if ancestor.0 != child.0 || ancestor.1 != child.1 || ancestor.2 != child.2 {
        return false;
    }
    match (&ancestor.3, &ancestor.4, &ancestor.5) {
        (None, None, None) => child.3.is_some() || child.4.is_some() || child.5.is_some(),
        (Some(ap), None, None) => child.3 == Some(*ap) && (child.4.is_some() || child.5.is_some()),
        (ap, Some(ai), None) => child.3 == *ap && child.4.as_ref() == Some(ai) && child.5.is_some(),
        _ => false,
    }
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

/// Total winner key for candidates sharing a logical coordinate (`INV-06`).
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

    let mut editions_by_doc: BTreeMap<DocKey, BTreeMap<EditionKey, EditionActivity>> =
        BTreeMap::new();
    for unit in units {
        let act = editions_by_doc
            .entry(doc_key(unit))
            .or_default()
            .entry(edition_key(unit))
            .or_default();
        if unit.envelope.valid_window.from <= as_of {
            act.has_effective_unit = true;
            act.effective_arts.insert(unit.coord.1.clone());
        } else {
            act.future_arts.insert(unit.coord.1.clone());
        }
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
        if let Some(to) = window.to {
            if as_of >= to {
                expired_count += 1;
                continue;
            }
        }

        if window.to.is_none() {
            let dk = doc_key(unit);
            let ek = edition_key(unit);
            let art = &unit.coord.1;
            let superseded_by_newer_edition = editions_by_doc.get(&dk).is_some_and(|editions| {
                editions
                    .range((std::ops::Bound::Excluded(ek), std::ops::Bound::Unbounded))
                    .any(|((ed_eff, _), act)| {
                        act.effective_arts.contains(art)
                            || (*ed_eff <= as_of
                                && act.has_effective_unit
                                && !act.future_arts.contains(art))
                    })
            });
            if superseded_by_newer_edition {
                shadowed_count += 1;
                continue;
            }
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

    let tombstones: Vec<(LogicalKey, CalendarDate)> = winners
        .iter()
        .filter(|(_, u)| is_indeterminate_tombstone(u))
        .map(|(k, u)| (k.clone(), u.envelope.valid_window.from))
        .collect();

    let mut projected: Vec<AstUnit> = Vec::with_capacity(winners.len());
    for (key, winner) in winners {
        if is_indeterminate_tombstone(&winner) {
            indeterminate_end_count += 1;
            continue;
        }
        let shadowed_by_ancestor_tombstone = winner.envelope.valid_window.to.is_none()
            && tombstones.iter().any(|(tk, t_from)| {
                winner.envelope.valid_window.from <= *t_from && is_strict_subcoord_of(tk, &key)
            });
        if shadowed_by_ancestor_tombstone {
            shadowed_count += 1;
            continue;
        }
        projected.push(winner);
    }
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
        unit_at(
            CorpusKind::Law,
            raw_id,
            &format!("MST-{raw_id}-{from}"),
            from,
            art,
            None,
            None,
            None,
            text,
            lifecycle,
            from,
            to,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn unit_at(
        corpus: CorpusKind,
        raw_id: &str,
        mst: &str,
        doc_eff: &str,
        art: &str,
        para: Option<u32>,
        item: Option<&str>,
        sub: Option<&str>,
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
                    eff_date: date(doc_eff),
                },
                art.to_string(),
                para,
                item.map(str::to_string),
                sub.map(str::to_string),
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

    fn assert_partition(p: &AsOfProjection) {
        assert_eq!(
            p.units.len()
                + p.shadowed_count
                + p.not_yet_effective_count
                + p.expired_count
                + p.indeterminate_end_count,
            p.input_count,
            "accounting buckets must partition input_count: {p:?}"
        );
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
        assert_partition(&p);
        assert_eq!(p.units.len(), 2);
        assert_eq!(p.get("LAW-A", "제10조").unwrap().text, "현행 제10조");
        assert_eq!(p.not_yet_effective_count, 1);
        assert_eq!(p.shadowed_count, 0);
    }

    #[test]
    fn positive_upcoming_wins_on_effective_date() {
        let p = project_as_of(&current_and_upcoming(), date("2027-01-01")).unwrap();
        assert_partition(&p);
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
        let before = project_as_of(&units, date("2026-12-31")).unwrap();
        assert_partition(&before);
        assert_eq!(before.units.len(), 1);
        let on = project_as_of(&units, date("2027-01-01")).unwrap();
        assert_partition(&on);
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
        assert_partition(&p);
        assert_eq!(p.units.len(), 0);
        assert_eq!(p.indeterminate_end_count, 1);
    }

    #[test]
    fn inv10_upcoming_deleted_tombstone_shadows_current_live_article_on_effective_date() {
        // BLK-1 (CX1) INV-10 positive + negative control pair
        let cur_live = unit(
            "LAW-A",
            "제10조",
            "현행 제10조",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let up_deleted = unit(
            "LAW-A",
            "제10조",
            "제10조 삭제 <2026. 6. 1.>",
            Lifecycle::Deleted,
            "2027-01-01",
            None,
        );

        let before =
            project_as_of(&[cur_live.clone(), up_deleted.clone()], date("2026-12-31")).unwrap();
        assert_partition(&before);
        assert_eq!(before.units.len(), 1);
        assert_eq!(before.units[0].text, "현행 제10조");
        assert_eq!(before.not_yet_effective_count, 1);
        assert_eq!(before.indeterminate_end_count, 0);

        let on_fwd =
            project_as_of(&[cur_live.clone(), up_deleted.clone()], date("2027-01-01")).unwrap();
        let on_rev = project_as_of(&[up_deleted, cur_live], date("2027-01-01")).unwrap();
        assert_eq!(on_fwd, on_rev);
        assert_partition(&on_fwd);
        assert!(on_fwd.units.is_empty());
        assert_eq!(on_fwd.shadowed_count, 1);
        assert_eq!(on_fwd.indeterminate_end_count, 1);

        let same_mst_p1 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-SAME",
            "2025-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "구 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let same_mst_del_root = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-SAME",
            "2025-01-01",
            "제10조",
            None,
            None,
            None,
            "제10조 삭제",
            Lifecycle::Deleted,
            "2027-01-01",
            None,
        );
        let collapsed =
            project_as_of(&[same_mst_p1, same_mst_del_root], date("2027-06-01")).unwrap();
        assert_partition(&collapsed);
        assert!(collapsed.units.is_empty());
        assert_eq!(collapsed.shadowed_count, 1);
        assert_eq!(collapsed.indeterminate_end_count, 1);
    }

    #[test]
    fn inv10_newer_edition_prevents_chimeric_subunits_while_preserving_deferred_articles() {
        // BLK-2 (CX2) INV-10 positive + negative control pair
        let cur_10_p1 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "구법 제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let cur_10_p2 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제10조",
            Some(2),
            None,
            None,
            "구법 제10조 제2항(폐지된 위임)",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let cur_15 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제15조",
            None,
            None,
            None,
            "현행 제15조",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let cur_99 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제99조",
            None,
            None,
            None,
            "구법 제99조",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let up_10_p1 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-2",
            "2027-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "신법 제10조 제1항",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let up_15_deferred = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-2",
            "2027-01-01",
            "제15조",
            None,
            None,
            None,
            "유예 개정 제15조",
            Lifecycle::Future,
            "2027-07-01",
            None,
        );

        let corpus = vec![
            cur_10_p1,
            cur_10_p2,
            cur_15,
            cur_99,
            up_10_p1,
            up_15_deferred,
        ];
        let mut reversed = corpus.clone();
        reversed.reverse();

        let before = project_as_of(&corpus, date("2026-12-31")).unwrap();
        assert_partition(&before);
        assert_eq!(before.units.len(), 4);
        assert_eq!(before.not_yet_effective_count, 2);

        let mid_fwd = project_as_of(&corpus, date("2027-03-01")).unwrap();
        let mid_rev = project_as_of(&reversed, date("2027-03-01")).unwrap();
        assert_eq!(mid_fwd, mid_rev);
        assert_partition(&mid_fwd);
        assert_eq!(mid_fwd.units.len(), 2);
        assert_eq!(
            mid_fwd
                .get_unit(CorpusKind::Law, "LAW-A", "제10조", Some(1), None, None)
                .unwrap()
                .text,
            "신법 제10조 제1항"
        );
        assert!(mid_fwd
            .get_unit(CorpusKind::Law, "LAW-A", "제10조", Some(2), None, None)
            .is_none());
        assert!(mid_fwd.get("LAW-A", "제99조").is_none());
        assert_eq!(mid_fwd.get("LAW-A", "제15조").unwrap().text, "현행 제15조");
        assert_eq!(mid_fwd.shadowed_count, 3);
        assert_eq!(mid_fwd.not_yet_effective_count, 1);

        let after = project_as_of(&corpus, date("2027-07-01")).unwrap();
        assert_partition(&after);
        assert_eq!(after.units.len(), 2);
        assert_eq!(
            after.get("LAW-A", "제15조").unwrap().text,
            "유예 개정 제15조"
        );
        assert_eq!(after.shadowed_count, 4);
    }

    #[test]
    fn inv10_full_coordinate_lookup_disambiguates_subunits_and_corpora() {
        // validNB-1 (CX3) INV-10 positive + negative control pair
        let p1 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-2",
            "2027-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "제10조 제1항",
            Lifecycle::Live,
            "2027-01-01",
            None,
        );
        let p2_i1_ga = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-2",
            "2027-01-01",
            "제10조",
            Some(2),
            Some("1"),
            Some("가"),
            "제10조 제2항 제1호 가목",
            Lifecycle::Live,
            "2027-01-01",
            None,
        );
        let root_law = unit_at(
            CorpusKind::Law,
            "SHARED-ID",
            "MST-L",
            "2025-01-01",
            "제1조",
            None,
            None,
            None,
            "법률 제1조",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let root_ord = unit_at(
            CorpusKind::LocalOrdinance,
            "SHARED-ID",
            "MST-O",
            "2025-01-01",
            "제1조",
            None,
            None,
            None,
            "조례 제1조",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );

        let proj = project_as_of(&[p1, p2_i1_ga, root_law, root_ord], date("2027-06-01")).unwrap();
        assert_partition(&proj);
        assert!(proj.get("LAW-A", "제10조").is_none());
        assert!(proj.get("SHARED-ID", "제1조").is_none());

        let stale_coord = UnitCoord(
            DocUid {
                corpus: CorpusKind::Law,
                raw_id: "LAW-A".to_string(),
                mst: "OLD-MST-1".to_string(),
                eff_date: date("2020-01-01"),
            },
            "제10조".to_string(),
            Some(2),
            Some("1".to_string()),
            Some("가".to_string()),
        );
        assert_eq!(
            proj.get_by_coord(&stale_coord).unwrap().text,
            "제10조 제2항 제1호 가목"
        );
        assert_eq!(
            proj.get_unit(CorpusKind::Law, "SHARED-ID", "제1조", None, None, None)
                .unwrap()
                .text,
            "법률 제1조"
        );
        assert_eq!(
            proj.get_unit(
                CorpusKind::LocalOrdinance,
                "SHARED-ID",
                "제1조",
                None,
                None,
                None,
            )
            .unwrap()
            .text,
            "조례 제1조"
        );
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
        let forward = project_as_of(&[a.clone(), b.clone()], date("2026-01-01")).unwrap();
        let reversed = project_as_of(&[b, a], date("2026-01-01")).unwrap();
        assert_eq!(forward, reversed);
        assert_partition(&forward);
        assert_eq!(forward.units.len(), 1);
        assert_eq!(forward.units[0].text, "나 본문");
    }

    #[test]
    fn deterministic_regardless_of_input_order() {
        let forward = current_and_upcoming();
        let mut reversed = forward.clone();
        reversed.reverse();
        let a = project_as_of(&forward, date("2027-06-01")).unwrap();
        let b = project_as_of(&reversed, date("2027-06-01")).unwrap();
        assert_eq!(a, b);
        assert_partition(&a);
        assert_eq!(a.input_count, 3);
    }
}
