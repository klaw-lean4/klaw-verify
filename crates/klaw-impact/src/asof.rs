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
//!   competes at its coordinate (and shadows every strictly lower sub-unit
//!   beneath it) so an upcoming repeal hides the prior `Live` version, and is
//!   then excluded from `units` into `indeterminate_end_count` (`INV-03`,
//!   `INV-05`).
//! - Document identity: klaw-xml emits `EFLAW_CURRENT_{법령ID}_{stem}` and
//!   `EFLAW_UPCOMING_{법령ID}_{stem}` as `DocUid.raw_id` (`stem` is the file
//!   stem, i.e. `mst`). Edition comparison therefore uses the canonical law
//!   identity [`normalize_doc_id`] (snapshot prefix and `_{mst}` suffix
//!   stripped) instead of the literal `raw_id`, so current and upcoming
//!   editions of the same law share one `(corpus, 법령ID)` document.
//! - Full-document edition supersession: each `eflaw_current`/`eflaw_upcoming`
//!   document is a complete snapshot per edition `(eff_date, mst)` that omits
//!   units/articles removed in a newer rewrite. A unit (open-ended or with a
//!   bounded `valid_window.to`, e.g. a 부칙 expiry clause) from an older edition
//!   of `(corpus, 법령ID)` is shadowed once a strictly newer edition has either
//!   taken effect at that exact logical coordinate (`from <= as_of`) or taken
//!   full document effect (`doc.eff_date <= as_of` with at least one effective
//!   unit) without deferring that coordinate past `as_of`. A coordinate where
//!   the newer edition already had a unit start and expire (`from <= as_of`,
//!   `to <= as_of`) is no longer deferred by a future unit there (e.g. a
//!   sunset followed by a re-enactment): the deferral only holds before the
//!   newer edition first takes effect at that coordinate (`INV-10`).
//! - An active repeal tombstone (`Deleted`/`Expired` with `to = None`) shadows
//!   every strictly lower coordinate beneath it in the same document from the
//!   same or an older edition, whatever the child's `from`/`to` — a descendant
//!   cannot outlive a repealed ancestor. A child of a strictly newer edition is
//!   not outliving the older repeal and is kept. When a `Live` and a `Deleted`
//!   candidate meet at the same coordinate with the same `from`/edition, the
//!   deletion wins.
//! - Tie-breaking across candidates sharing a logical coordinate uses a total,
//!   input-order-independent key covering every `AstUnit` field (`INV-06`), and
//!   projected units keep their original envelope untouched (`INV-04`).

use std::collections::{BTreeMap, BTreeSet};

use klaw_spec::{AstUnit, CalendarDate, CorpusKind, DocRole, DocUid, Lifecycle, UnitCoord};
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
    /// `raw_id` may be either the literal `DocUid.raw_id` or the canonical
    /// document identity (e.g. `123456` for `EFLAW_CURRENT_123456_111111`).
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
                && raw_id_matches(doc, raw_id)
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
    /// sub-units (a root prose unit projected together with paragraph units) or
    /// when multiple corpora share the document identity.
    pub fn get(&self, raw_id: &str, art: &str) -> Option<&AstUnit> {
        let mut root: Option<&AstUnit> = None;
        for u in &self.units {
            let UnitCoord(doc, u_art, u_para, u_item, u_sub) = &u.coord;
            if !raw_id_matches(doc, raw_id) || u_art != art {
                continue;
            }
            if u_para.is_none() && u_item.is_none() && u_sub.is_none() {
                if root.is_some() {
                    return None;
                }
                root = Some(u);
            } else {
                return None;
            }
        }
        root
    }
}

type DocKey = (u8, String);
type EditionKey = (CalendarDate, String);
/// `(art, para, item, sub)` — one logical coordinate inside a document.
type SubCoordKey = (String, Option<u32>, Option<String>, Option<String>);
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
    effective_coords: BTreeSet<SubCoordKey>,
    future_coords: BTreeSet<SubCoordKey>,
    /// Coordinates where this edition already had a unit start on or before
    /// `as_of` and expire (`from <= as_of`, `to <= as_of`). A future unit at
    /// such a coordinate is a re-enactment, not a pre-first-effect deferral,
    /// so it must not preserve the superseded older edition there.
    past_coords: BTreeSet<SubCoordKey>,
}

/// Snapshot prefixes klaw-xml puts in front of `eflaw_current`/`eflaw_upcoming` ids.
const EFLAW_SNAPSHOT_PREFIXES: [&str; 2] = ["EFLAW_CURRENT_", "EFLAW_UPCOMING_"];

/// Canonical document identity shared by every edition of one law.
///
/// klaw-xml writes `EFLAW_CURRENT_{법령ID}_{stem}` and
/// `EFLAW_UPCOMING_{법령ID}_{stem}` into `DocUid.raw_id`, with `stem` equal to
/// the file stem (`DocUid.mst`). Comparing literal `raw_id` values would keep
/// the current and upcoming editions of one law apart, so strip the snapshot
/// prefix and the `_{mst}` suffix; every other `raw_id` is its own identity.
pub(crate) fn normalize_doc_id(raw_id: &str, mst: &str) -> String {
    for prefix in EFLAW_SNAPSHOT_PREFIXES {
        if let Some(rest) = raw_id.strip_prefix(prefix) {
            if !mst.is_empty() {
                let suffix = format!("_{mst}");
                if let Some(base) = rest.strip_suffix(&suffix) {
                    if !base.is_empty() {
                        return base.to_string();
                    }
                }
            }
            return rest.to_string();
        }
    }
    raw_id.to_string()
}

/// Matches a lookup key against a document by its literal `raw_id`, by its
/// canonical document identity, or by a snapshot-prefixed id of the same law
/// (`EFLAW_CURRENT_{법령ID}_{stem}` / `EFLAW_UPCOMING_{법령ID}_{stem}`).
pub(crate) fn raw_id_matches(doc: &DocUid, query: &str) -> bool {
    if doc.raw_id == query {
        return true;
    }
    let identity = normalize_doc_id(&doc.raw_id, &doc.mst);
    if identity == query {
        return true;
    }
    EFLAW_SNAPSHOT_PREFIXES.iter().any(|prefix| {
        query.strip_prefix(prefix).is_some_and(|rest| {
            rest.strip_prefix(&identity)
                .is_some_and(|tail| tail.len() > 1 && tail.starts_with('_'))
        })
    })
}

pub(crate) fn corpus_rank(kind: CorpusKind) -> u8 {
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
    (
        corpus_rank(doc.corpus),
        normalize_doc_id(&doc.raw_id, &doc.mst),
    )
}

fn edition_key(unit: &AstUnit) -> EditionKey {
    let doc = &unit.coord.0;
    (doc.eff_date, doc.mst.clone())
}

fn sub_coord_key(unit: &AstUnit) -> SubCoordKey {
    let UnitCoord(_, art, para, item, sub) = &unit.coord;
    (art.clone(), *para, item.clone(), sub.clone())
}

fn logical_key(unit: &AstUnit) -> LogicalKey {
    let UnitCoord(doc, art, para, item, sub) = &unit.coord;
    (
        corpus_rank(doc.corpus),
        normalize_doc_id(&doc.raw_id, &doc.mst),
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

/// At a simultaneous same-coordinate tie the deletion marker outranks the
/// live text: a repeal effective on the same date wins over the repealed text.
fn lifecycle_rank(lifecycle: Lifecycle) -> u8 {
    match lifecycle {
        Lifecycle::Deleted => 3,
        Lifecycle::Live => 2,
        Lifecycle::Future => 1,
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
/// The literal `DocUid.raw_id` is the final tie-breaker: the logical key only
/// fixes its normalized form, so without it two units differing solely by the
/// snapshot prefix (`EFLAW_CURRENT_*` vs `EFLAW_UPCOMING_*`) would leave the
/// winner to input order.
type WinnerRank<'a> = (
    CalendarDate,
    CalendarDate,
    &'a str,
    (bool, Option<CalendarDate>),
    u8,
    Option<&'a str>,
    &'a str,
    u8,
    u8,
    bool,
    bool,
    &'a str,
);

fn winner_rank(unit: &AstUnit) -> WinnerRank<'_> {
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
        unit.coord.0.raw_id.as_str(),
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
        let sub = sub_coord_key(unit);
        let expired = unit.envelope.valid_window.to.is_some_and(|to| as_of >= to);
        if unit.envelope.valid_window.from <= as_of && !expired {
            act.has_effective_unit = true;
            act.effective_coords.insert(sub);
        } else if unit.envelope.valid_window.from > as_of {
            act.future_coords.insert(sub);
        } else if unit
            .envelope
            .valid_window
            .to
            .is_some_and(|to| unit.envelope.valid_window.from < to)
        {
            // Started on or before `as_of` and already expired with a
            // non-empty window (`from < to`): the edition took effect at this
            // coordinate and then sunset (BLK-1). A zero-length (`from == to`)
            // or inverted (`from > to`) window was never in force on any date,
            // so it must not count as having taken effect here: with a future
            // unit at the same coordinate it stays a pure deferral and does
            // not shadow the old edition's unit (validNB-1).
            act.past_coords.insert(sub);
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

        let dk = doc_key(unit);
        let ek = edition_key(unit);
        let sub = sub_coord_key(unit);
        let superseded_by_newer_edition = editions_by_doc.get(&dk).is_some_and(|editions| {
            editions
                .range((std::ops::Bound::Excluded(ek), std::ops::Bound::Unbounded))
                .any(|((ed_eff, _), act)| {
                    act.effective_coords.contains(&sub)
                        || (*ed_eff <= as_of
                            && act.has_effective_unit
                            && (!act.future_coords.contains(&sub)
                                || act.past_coords.contains(&sub)))
                })
        });
        if superseded_by_newer_edition {
            shadowed_count += 1;
            continue;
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

    let tombstones: Vec<(LogicalKey, EditionKey)> = winners
        .iter()
        .filter(|(_, u)| is_indeterminate_tombstone(u))
        .map(|(k, u)| (k.clone(), edition_key(u)))
        .collect();

    let mut projected: Vec<AstUnit> = Vec::with_capacity(winners.len());
    for (key, winner) in winners {
        if is_indeterminate_tombstone(&winner) {
            indeterminate_end_count += 1;
            continue;
        }
        // An active repeal tombstone shadows every strict descendant, however
        // its child is windowed and whenever that child starts — except a child
        // that belongs to a strictly newer edition than the tombstone: that
        // newer edition's in-force unit is not outliving the older repeal.
        let winner_edition = edition_key(&winner);
        let shadowed_by_ancestor_tombstone = tombstones.iter().any(|(tk, tombstone_edition)| {
            is_strict_subcoord_of(tk, &key) && winner_edition <= *tombstone_edition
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

    const EFLAW_CURRENT_XML: &str = r#"<법령><기본정보><법령ID>123456</법령ID><법령명_한글>시험법</법령명_한글><법종구분>법률</법종구분><시행일자>20250101</시행일자></기본정보><조문><조문단위><조문번호>53</조문번호><조문가지번호>00</조문가지번호><조문제목>위임</조문제목><조문내용>제53조(위임)</조문내용><항><항번호>①</항번호><항내용>① 대통령령으로 정하는 사항은 다음 각 호와 같다.</항내용></항><항><항번호>③</항번호><항내용>③ 기존 시험조항은 이 법 시행 후에도 효력을 가진다.</항내용></항></조문단위></조문><부칙><부칙단위><부칙공포일자>20250101</부칙공포일자><부칙공포번호>1</부칙공포번호><부칙내용>부칙 &lt;제1호, 2025. 1. 1.&gt; 제1조(시행일) 이 법은 공포한 날부터 시행한다. 제2조(유효기간) 제53조제3항의 개정규정은 2027년 12월 31일까지 효력을 가진다.</부칙내용></부칙단위></부칙></법령>"#;

    const EFLAW_UPCOMING_XML: &str = r#"<법령><기본정보><법령ID>123456</법령ID><법령명_한글>시험법</법령명_한글><법종구분>법률</법종구분><시행일자>20270101</시행일자></기본정보><조문><조문단위><조문번호>53</조문번호><조문가지번호>00</조문가지번호><조문제목>위임</조문제목><조문내용>제53조(위임)</조문내용><항><항번호>①</항번호><항내용>① 대통령령으로 정하는 사항은 개정되었습니다.</항내용></항></조문단위></조문></법령>"#;

    const EFLAW_UPCOMING_DELETED_XML: &str = r#"<법령><기본정보><법령ID>123456</법령ID><법령명_한글>시험법</법령명_한글><법종구분>법률</법종구분><시행일자>20270101</시행일자></기본정보><조문><조문단위><조문번호>53</조문번호><조문가지번호>00</조문가지번호><조문시행일자>20270101</조문시행일자><조문내용>제53조 삭제 &lt;2026. 6. 1.&gt;</조문내용></조문단위></조문></법령>"#;

    /// Runs the producer path `klaw_xml::parse_doc_xml` → `law_to_ast_v1` and
    /// returns the produced document uid plus its AST units.
    fn parse_eflaw(tag: &str, doc: &str, stem: &str, xml: &str) -> (DocUid, Vec<AstUnit>) {
        let dir =
            std::env::temp_dir().join(format!("klaw-impact-asof-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{stem}.xml"));
        std::fs::write(&path, xml).unwrap();
        let law = klaw_xml::parse_doc_xml(path.to_str().unwrap(), doc)
            .unwrap()
            .expect("eflaw XML must parse to a Law");
        let ast = klaw_xml::ast_v1::law_to_ast_v1(&law, None).expect("Law must convert to AST v1");
        let _ = std::fs::remove_dir_all(&dir);
        (ast.doc_uid, ast.units)
    }

    fn project_both_orders(units: &[AstUnit], as_of: &str) -> AsOfProjection {
        let mut reversed = units.to_vec();
        reversed.reverse();
        let forward = project_as_of(units, date(as_of)).unwrap();
        let backward = project_as_of(&reversed, date(as_of)).unwrap();
        assert_eq!(forward, backward, "INV-06: input order must not matter");
        assert_partition(&forward);
        forward
    }

    /// Compact fixture for the edition-sunset family (T1~T8): a LAW-A 제10조
    /// unit with explicit edition `mst`/`doc_eff` and paragraph.
    #[allow(clippy::too_many_arguments)]
    fn sunset_unit(
        mst: &str,
        doc_eff: &str,
        para: Option<u32>,
        text: &str,
        lifecycle: Lifecycle,
        from: &str,
        to: Option<&str>,
    ) -> AstUnit {
        unit_at(
            CorpusKind::Law,
            "LAW-A",
            mst,
            doc_eff,
            "제10조",
            para,
            None,
            None,
            text,
            lifecycle,
            from,
            to,
        )
    }

    fn unit_texts(p: &AsOfProjection) -> Vec<&str> {
        p.units.iter().map(|u| u.text.as_str()).collect()
    }

    #[test]
    fn inv10_klaw_xml_eflaw_current_and_upcoming_share_document_identity() {
        // BLK-1 INV-10 positive + negative control on real klaw-xml output.
        let (cur_uid, cur_units) = parse_eflaw("cur", "eflaw_current", "111111", EFLAW_CURRENT_XML);
        let (up_uid, up_units) = parse_eflaw("up", "eflaw_upcoming", "222222", EFLAW_UPCOMING_XML);
        assert_eq!(cur_uid.raw_id, "EFLAW_CURRENT_123456_111111");
        assert_eq!(cur_uid.mst, "111111");
        assert_eq!(up_uid.raw_id, "EFLAW_UPCOMING_123456_222222");
        assert_eq!(up_uid.mst, "222222");
        assert_eq!(cur_units.len(), 3, "제53조 제1항, 제53조 제3항, 부칙");
        assert_eq!(up_units.len(), 1, "제53조 제1항");

        let cur_p3 = cur_units
            .iter()
            .find(|u| u.coord.2 == Some(3))
            .expect("current 제53조 제3항 unit");
        assert_eq!(cur_p3.envelope.valid_window.to, Some(date("2027-12-31")));
        assert_eq!(cur_p3.envelope.lifecycle, Lifecycle::Live);
        assert_eq!(up_units[0].coord.2, Some(1));
        assert_eq!(up_units[0].envelope.lifecycle, Lifecycle::Future);

        let mut units = cur_units;
        units.extend(up_units);

        // Negative control: before the upcoming edition takes effect the current
        // edition is projected as is, with the upcoming unit parked.
        let before = project_both_orders(&units, "2026-12-31");
        assert_eq!(before.units.len(), 3);
        assert_eq!(before.not_yet_effective_count, 1);
        assert_eq!(before.shadowed_count, 0);
        assert_eq!(
            before
                .get_unit(CorpusKind::Law, "123456", "제53조", Some(1), None, None)
                .unwrap()
                .text,
            "① 대통령령으로 정하는 사항은 다음 각 호와 같다."
        );

        // Positive: from the upcoming effective date only the upcoming version
        // remains; the current open paragraph, the current boundary-window
        // paragraph and the current 부칙 are all superseded.
        let after = project_both_orders(&units, "2027-06-01");
        assert_eq!(after.units.len(), 1);
        assert_eq!(after.shadowed_count, 3);
        assert_eq!(after.not_yet_effective_count, 0);
        assert_eq!(after.expired_count, 0);
        assert_eq!(after.indeterminate_end_count, 0);
        let projected = &after.units[0];
        assert_eq!(projected.coord.0.raw_id, "EFLAW_UPCOMING_123456_222222");
        assert_eq!(projected.coord.2, Some(1));
        assert_eq!(
            projected.text,
            "① 대통령령으로 정하는 사항은 개정되었습니다."
        );

        // Lookup reaches the projected unit by canonical 법령ID as well as by any
        // edition's literal raw_id.
        for key in [
            "123456",
            "EFLAW_CURRENT_123456_111111",
            "EFLAW_UPCOMING_123456_222222",
        ] {
            let found = after
                .get_unit(CorpusKind::Law, key, "제53조", Some(1), None, None)
                .unwrap_or_else(|| panic!("lookup by {key} must reach the projected unit"));
            assert_eq!(found.text, "① 대통령령으로 정하는 사항은 개정되었습니다.");
        }
        // 제53조 is decomposed into paragraphs, so the root-only `get` is None.
        assert!(after.get("123456", "제53조").is_none());
    }

    #[test]
    fn inv10_klaw_xml_upcoming_repeal_tombstone_hides_current_text() {
        // BLK-1 deletion variant INV-10 positive + negative control.
        let (_cur_uid, cur_units) =
            parse_eflaw("cur-del", "eflaw_current", "111111", EFLAW_CURRENT_XML);
        let (del_uid, del_units) = parse_eflaw(
            "del",
            "eflaw_upcoming",
            "333333",
            EFLAW_UPCOMING_DELETED_XML,
        );
        assert_eq!(del_uid.raw_id, "EFLAW_UPCOMING_123456_333333");
        assert_eq!(del_units.len(), 1);
        assert_eq!(del_units[0].envelope.lifecycle, Lifecycle::Deleted);
        assert_eq!(del_units[0].coord.2, None);
        assert_eq!(del_units[0].envelope.valid_window.to, None);

        let mut units = cur_units;
        units.extend(del_units);

        let before = project_both_orders(&units, "2026-12-31");
        assert_eq!(before.units.len(), 3);
        assert_eq!(before.not_yet_effective_count, 1);
        assert_eq!(before.indeterminate_end_count, 0);

        let after = project_both_orders(&units, "2027-06-01");
        assert!(
            after.units.is_empty(),
            "repealed article must not leak: {:?}",
            after.units
        );
        assert_eq!(after.shadowed_count, 3);
        assert_eq!(after.indeterminate_end_count, 1);
        assert_eq!(after.expired_count, 0);
    }

    #[test]
    fn inv10_partially_deferred_new_edition_preserves_deferred_old_paragraph() {
        // BLK-2 INV-10 positive + negative control: the deferral guard is per
        // coordinate, not per article.
        let old_p1 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "구 제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let old_p2 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제10조",
            Some(2),
            None,
            None,
            "구 제10조 제2항(유예 중)",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let new_p1 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-2",
            "2027-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "신 제10조 제1항",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let new_p2 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-2",
            "2027-01-01",
            "제10조",
            Some(2),
            None,
            None,
            "신 제10조 제2항",
            Lifecycle::Future,
            "2027-07-01",
            None,
        );
        let units = vec![old_p1, old_p2, new_p1, new_p2];

        let mid = project_both_orders(&units, "2027-03-01");
        assert_eq!(mid.units.len(), 2);
        assert_eq!(mid.shadowed_count, 1);
        assert_eq!(mid.not_yet_effective_count, 1);
        assert_eq!(
            mid.get_unit(CorpusKind::Law, "LAW-A", "제10조", Some(1), None, None)
                .unwrap()
                .text,
            "신 제10조 제1항"
        );
        assert_eq!(
            mid.get_unit(CorpusKind::Law, "LAW-A", "제10조", Some(2), None, None)
                .unwrap()
                .text,
            "구 제10조 제2항(유예 중)"
        );

        let after = project_both_orders(&units, "2027-07-01");
        assert_eq!(after.units.len(), 2);
        assert_eq!(after.shadowed_count, 2);
        assert_eq!(after.not_yet_effective_count, 0);
        assert_eq!(
            after
                .get_unit(CorpusKind::Law, "LAW-A", "제10조", Some(2), None, None)
                .unwrap()
                .text,
            "신 제10조 제2항"
        );
    }

    #[test]
    fn inv10_bounded_window_old_edition_unit_is_superseded_by_newer_edition() {
        // BLK-3 probe 1: a `to = Some(...)` old unit is not exempt from edition
        // supersession (newer edition omits 제10조 제2항).
        let old_p1 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "구 제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let old_p2 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제10조",
            Some(2),
            None,
            None,
            "구 제10조 제2항(경계 창)",
            Lifecycle::Live,
            "2025-01-01",
            Some("2030-01-01"),
        );
        let new_p1 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-2",
            "2027-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "신 제10조 제1항",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let units = vec![old_p1, old_p2, new_p1];

        let before = project_both_orders(&units, "2026-12-31");
        assert_eq!(before.units.len(), 2);
        assert_eq!(before.not_yet_effective_count, 1);
        assert_eq!(before.shadowed_count, 0);

        let after = project_both_orders(&units, "2027-06-01");
        assert_eq!(after.units.len(), 1);
        assert_eq!(after.units[0].text, "신 제10조 제1항");
        assert_eq!(after.shadowed_count, 2);
        assert!(after
            .get_unit(CorpusKind::Law, "LAW-A", "제10조", Some(2), None, None)
            .is_none());
    }

    #[test]
    fn inv10_bounded_window_unit_hidden_by_newer_edition_repeal_tombstone() {
        // BLK-3 probe 2.
        let old_root = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제10조",
            None,
            None,
            None,
            "구 제10조",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let old_p1 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "구 제10조 제1항(2030까지 유효)",
            Lifecycle::Live,
            "2025-01-01",
            Some("2030-01-01"),
        );
        let new_deleted = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-2",
            "2027-01-01",
            "제10조",
            None,
            None,
            None,
            "제10조 삭제",
            Lifecycle::Deleted,
            "2027-01-01",
            None,
        );
        let units = vec![old_root, old_p1, new_deleted];

        let before = project_both_orders(&units, "2026-12-31");
        assert_eq!(before.units.len(), 2);
        assert_eq!(before.not_yet_effective_count, 1);

        let after = project_both_orders(&units, "2027-06-01");
        assert!(after.units.is_empty());
        assert_eq!(after.shadowed_count, 2);
        assert_eq!(after.indeterminate_end_count, 1);
    }

    #[test]
    fn inv10_same_edition_tombstone_hides_bounded_window_descendant() {
        // BLK-3 probe 3.
        let root_deleted = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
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
        let child_bounded = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "제10조 제1항(2030까지 유효)",
            Lifecycle::Live,
            "2025-01-01",
            Some("2030-01-01"),
        );
        let units = vec![root_deleted, child_bounded];

        let before = project_both_orders(&units, "2026-12-31");
        assert_eq!(before.units.len(), 1);
        assert_eq!(before.units[0].text, "제10조 제1항(2030까지 유효)");
        assert_eq!(before.not_yet_effective_count, 1);
        assert_eq!(before.indeterminate_end_count, 0);

        let after = project_both_orders(&units, "2027-06-01");
        assert!(after.units.is_empty());
        assert_eq!(after.shadowed_count, 1);
        assert_eq!(after.indeterminate_end_count, 1);
    }

    #[test]
    fn inv10_ancestor_tombstone_shadows_later_starting_descendant() {
        // validNB-1(a): a child starting after the ancestor tombstone's `from`.
        let root_deleted = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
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
        let child_late = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "삭제 뒤 신설 제10조 제1항",
            Lifecycle::Live,
            "2027-06-01",
            None,
        );
        let units = vec![root_deleted, child_late];

        // Before the child officially starts: tombstone active, child pending.
        let mid = project_both_orders(&units, "2027-03-01");
        assert!(mid.units.is_empty());
        assert_eq!(mid.not_yet_effective_count, 1);
        assert_eq!(mid.indeterminate_end_count, 1);
        assert_eq!(mid.shadowed_count, 0);

        // Once the child starts it is still shadowed by the repealed ancestor.
        let after = project_both_orders(&units, "2027-06-01");
        assert!(after.units.is_empty());
        assert_eq!(after.shadowed_count, 1);
        assert_eq!(after.indeterminate_end_count, 1);
    }

    #[test]
    fn inv10_simultaneous_live_and_deleted_same_coordinate_deletion_wins() {
        // validNB-1(b): same coord, same from, same edition -> deletion wins.
        let live = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2027-01-01",
            "제10조",
            None,
            None,
            None,
            "현행 제10조",
            Lifecycle::Live,
            "2027-01-01",
            None,
        );
        let deleted = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2027-01-01",
            "제10조",
            None,
            None,
            None,
            "제10조 삭제",
            Lifecycle::Deleted,
            "2027-01-01",
            None,
        );
        let simultaneous = project_both_orders(&[live.clone(), deleted.clone()], "2027-06-01");
        assert!(simultaneous.units.is_empty());
        assert_eq!(simultaneous.shadowed_count, 1);
        assert_eq!(simultaneous.indeterminate_end_count, 1);

        // Negative control: a deletion that starts later is not yet in force,
        // so the live text is still projected.
        let later_deleted = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2027-01-01",
            "제10조",
            None,
            None,
            None,
            "제10조 삭제",
            Lifecycle::Deleted,
            "2027-07-01",
            None,
        );
        let pending = project_both_orders(&[live, later_deleted], "2027-03-01");
        assert_eq!(pending.units.len(), 1);
        assert_eq!(pending.units[0].text, "현행 제10조");
        assert_eq!(pending.not_yet_effective_count, 1);
        assert_eq!(pending.indeterminate_end_count, 0);
    }

    #[test]
    fn get_returns_none_for_article_decomposed_into_root_and_paragraphs() {
        // validNB-2: klaw-xml emits a root prose unit together with paragraph
        // units; the root-only `get` must report the decomposition as None.
        let root = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제10조",
            None,
            None,
            None,
            "제10조(목적) 도입부",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let p1 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let root_only = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제11조",
            None,
            None,
            None,
            "제11조(목적) 단일 조문",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let proj = project_both_orders(&[root, p1, root_only], "2026-01-01");
        assert_eq!(proj.units.len(), 3);
        assert!(proj.get("LAW-A", "제10조").is_none());
        assert_eq!(
            proj.get_unit(CorpusKind::Law, "LAW-A", "제10조", None, None, None)
                .unwrap()
                .text,
            "제10조(목적) 도입부"
        );
        // Negative control: an undecomposed root article is still returned.
        assert_eq!(
            proj.get("LAW-A", "제11조").unwrap().text,
            "제11조(목적) 단일 조문"
        );
    }

    #[test]
    fn inv10_early_effective_article_in_pending_edition_supersedes_old_deferred_paragraph() {
        // The newer edition's document effective date is still ahead, but its
        // 제10조 제1항 is already in force (조문시행일자). The old edition's
        // 제10조 제1항 (deferred later) must be superseded by the coordinate-level
        // effective check; the old 제10조 제2항 stays until the new edition
        // takes full document effect.
        let old_p1 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "구 제10조 제1항(2027-01-01 시행)",
            Lifecycle::Live,
            "2027-01-01",
            None,
        );
        let old_p2 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제10조",
            Some(2),
            None,
            None,
            "구 제10조 제2항(2027-01-01 시행)",
            Lifecycle::Live,
            "2027-01-01",
            None,
        );
        let new_p1 = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-2",
            "2027-07-01",
            "제10조",
            Some(1),
            None,
            None,
            "신 제10조 제1항(조문 선시행)",
            Lifecycle::Future,
            "2026-12-01",
            None,
        );
        let units = vec![old_p1, old_p2, new_p1];

        let mid = project_both_orders(&units, "2027-03-01");
        assert_eq!(mid.units.len(), 2);
        assert_eq!(mid.shadowed_count, 1);
        assert_eq!(
            mid.get_unit(CorpusKind::Law, "LAW-A", "제10조", Some(1), None, None)
                .unwrap()
                .text,
            "신 제10조 제1항(조문 선시행)"
        );
        assert_eq!(
            mid.get_unit(CorpusKind::Law, "LAW-A", "제10조", Some(2), None, None)
                .unwrap()
                .text,
            "구 제10조 제2항(2027-01-01 시행)"
        );

        let after = project_both_orders(&units, "2027-08-01");
        assert_eq!(after.units.len(), 1);
        assert_eq!(after.units[0].text, "신 제10조 제1항(조문 선시행)");
        assert_eq!(after.shadowed_count, 2);
    }

    #[test]
    fn inv10_expired_newer_edition_unit_does_not_ghost_supersede_old_edition() {
        // CX1a: newer edition has only an expired unit at the same coordinate
        // (제10조 제1항). The live old edition unit must survive.
        let old = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2020-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "구 제10조 제1항",
            Lifecycle::Live,
            "2020-01-01",
            None,
        );
        let expired_same = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-2",
            "2020-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "만료된 신 제10조 제1항",
            Lifecycle::Live,
            "2020-01-01",
            Some("2024-01-01"),
        );
        let p = project_both_orders(&[old.clone(), expired_same.clone()], "2026-06-01");
        assert_eq!(p.units.len(), 1, "{p:?}");
        assert_eq!(p.units[0].text, "구 제10조 제1항");
        assert_eq!(p.expired_count, 1);
        assert_eq!(p.shadowed_count, 0);

        // Boundary: on the exact expiry date (as_of == to) the newer unit is
        // already expired (same boundary as the main loop), so it must not
        // supersede the old live unit.
        let p = project_both_orders(&[old.clone(), expired_same.clone()], "2024-01-01");
        assert_eq!(p.units.len(), 1, "{p:?}");
        assert_eq!(p.units[0].text, "구 제10조 제1항");
        assert_eq!(p.expired_count, 1);
        assert_eq!(p.shadowed_count, 0);

        // Negative control: one day before expiry the newer unit is still in
        // force and supersedes the old edition unit as before.
        let p = project_both_orders(&[old.clone(), expired_same], "2023-12-31");
        assert_eq!(p.units.len(), 1, "{p:?}");
        assert_eq!(p.units[0].text, "만료된 신 제10조 제1항");
        assert_eq!(p.expired_count, 0);
        assert_eq!(p.shadowed_count, 1);

        // CX1b: newer edition has only an expired 제10조 제2항 (different coordinate).
        let expired_other = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-2",
            "2020-01-01",
            "제10조",
            Some(2),
            None,
            None,
            "만료된 신 제10조 제2항",
            Lifecycle::Live,
            "2020-01-01",
            Some("2024-01-01"),
        );
        let p = project_both_orders(&[old.clone(), expired_other], "2026-06-01");
        assert_eq!(p.units.len(), 1, "{p:?}");
        assert_eq!(p.units[0].text, "구 제10조 제1항");
        assert_eq!(p.expired_count, 1);
        assert_eq!(p.shadowed_count, 0);

        // Positive control: a newer edition with a live unit still supersedes.
        let live_new = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-2",
            "2022-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "신 제10조 제1항",
            Lifecycle::Live,
            "2022-01-01",
            None,
        );
        let p = project_both_orders(&[old, live_new], "2026-06-01");
        assert_eq!(p.units.len(), 1, "{p:?}");
        assert_eq!(p.units[0].text, "신 제10조 제1항");
        assert_eq!(p.shadowed_count, 1);
    }

    #[test]
    fn inv10_pending_newer_edition_with_only_future_unit_does_not_shadow_old_edition() {
        // M20: the newer edition's document effective date is already reached
        // (eff_date 2025-01-01 <= as_of) but its only unit (제10조 제2항) starts
        // in 2027. The old edition's 제10조 제1항 must not be ghost-superseded.
        let old = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2020-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "구 제10조 제1항",
            Lifecycle::Live,
            "2020-01-01",
            None,
        );
        let future_new = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-2",
            "2025-01-01",
            "제10조",
            Some(2),
            None,
            None,
            "신 제10조 제2항(2027-01-01 시행)",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let p = project_both_orders(&[old, future_new], "2026-06-01");
        assert_eq!(p.units.len(), 1, "{p:?}");
        assert_eq!(p.units[0].text, "구 제10조 제1항");
        assert_eq!(p.shadowed_count, 0);
        assert_eq!(p.not_yet_effective_count, 1);
        assert_eq!(p.expired_count, 0);
    }

    #[test]
    fn inv10_newer_edition_descendant_is_not_shadowed_by_older_edition_repeal_tombstone() {
        // Old edition MST-1 repeals 제10조 from 2027-01-01. A descendant that
        // belongs to a strictly newer edition (MST-2) is not outliving that
        // repeal, while a same-edition descendant still is.
        let tomb = || {
            unit_at(
                CorpusKind::Law,
                "LAW-A",
                "MST-1",
                "2025-01-01",
                "제10조",
                None,
                None,
                None,
                "제10조 삭제",
                Lifecycle::Deleted,
                "2027-01-01",
                None,
            )
        };

        // B: MST-2 is still upcoming (doc eff 2027-07-01) but its 제10조 제1항
        // starts early on 2027-01-01 (조문 선시행).
        let b_child = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-2",
            "2027-07-01",
            "제10조",
            Some(1),
            None,
            None,
            "신판 제10조 제1항(조문 선시행)",
            Lifecycle::Future,
            "2027-01-01",
            None,
        );
        let units = [tomb(), b_child];
        for as_of in ["2027-03-01", "2027-06-01"] {
            let p = project_both_orders(&units, as_of);
            assert_eq!(p.units.len(), 1, "{as_of}: {p:?}");
            assert_eq!(p.units[0].text, "신판 제10조 제1항(조문 선시행)");
            assert_eq!(p.shadowed_count, 0, "{as_of}: {p:?}");
            assert_eq!(p.not_yet_effective_count, 0, "{as_of}: {p:?}");
            assert_eq!(p.expired_count, 0, "{as_of}: {p:?}");
            assert_eq!(p.indeterminate_end_count, 1, "{as_of}: {p:?}");
        }
        // Once the newer edition takes full document effect, the older-edition
        // repeal tombstone is itself superseded by the newer edition.
        let after = project_both_orders(&units, "2027-08-01");
        assert_eq!(after.units.len(), 1, "{after:?}");
        assert_eq!(after.units[0].text, "신판 제10조 제1항(조문 선시행)");
        assert_eq!(after.shadowed_count, 1);
        assert_eq!(after.indeterminate_end_count, 0);

        // F: same upcoming edition, child starting 2027-06-01 (from later than
        // the tombstone's 2027-01-01).
        let f_child = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-2",
            "2027-07-01",
            "제10조",
            Some(1),
            None,
            None,
            "신판 제10조 제1항(2027-06-01 선시행)",
            Lifecycle::Future,
            "2027-06-01",
            None,
        );
        let f_units = [tomb(), f_child];
        let p = project_both_orders(&f_units, "2027-06-15");
        assert_eq!(p.units.len(), 1, "{p:?}");
        assert_eq!(p.units[0].text, "신판 제10조 제1항(2027-06-01 선시행)");
        assert_eq!(p.shadowed_count, 0);
        assert_eq!(p.not_yet_effective_count, 0);
        assert_eq!(p.expired_count, 0);
        assert_eq!(p.indeterminate_end_count, 1);
        let after = project_both_orders(&f_units, "2027-08-01");
        assert_eq!(after.units.len(), 1, "{after:?}");
        assert_eq!(after.units[0].text, "신판 제10조 제1항(2027-06-01 선시행)");
        assert_eq!(after.shadowed_count, 1);
        assert_eq!(after.indeterminate_end_count, 0);

        // D control: a descendant of the same edition (MST-1) starting later
        // is still shadowed by the ancestor repeal tombstone.
        let d_child = unit_at(
            CorpusKind::Law,
            "LAW-A",
            "MST-1",
            "2025-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "같은 판본 늦은 자식",
            Lifecycle::Live,
            "2027-06-01",
            None,
        );
        let d_units = [tomb(), d_child];
        let before = project_both_orders(&d_units, "2027-03-01");
        assert!(before.units.is_empty(), "{before:?}");
        assert_eq!(before.shadowed_count, 0);
        assert_eq!(before.not_yet_effective_count, 1);
        assert_eq!(before.indeterminate_end_count, 1);
        let after = project_both_orders(&d_units, "2027-06-01");
        assert!(after.units.is_empty(), "{after:?}");
        assert_eq!(after.shadowed_count, 1);
        assert_eq!(after.indeterminate_end_count, 1);
    }

    #[test]
    fn inv10_sunset_newer_edition_unit_does_not_resurrect_old_edition_paragraph() {
        // CX-SUNSET (T1, scenario A): E1(MST-1, 2025) 제10조 제1·2항 live open;
        // E2(MST-2, 2026) 제10조 제1항 live open and 제2항 live
        // [2026-01-01, 2027-01-01) — a sunset unit. From 2027-01-01 the older
        // edition's 제2항 must stay superseded: an expired unit is neither
        // effective nor deferred, so it must not make the newer edition look
        // "deferred" at that coordinate and resurrect the old paragraph.
        let old_p1 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(1),
            "구 제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let old_p2 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(2),
            "구 제10조 제2항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let new_p1 = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(1),
            "신 제10조 제1항",
            Lifecycle::Live,
            "2026-01-01",
            None,
        );
        let new_p2 = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(2),
            "신 제10조 제2항(일몰)",
            Lifecycle::Live,
            "2026-01-01",
            Some("2027-01-01"),
        );
        let units = [old_p1.clone(), old_p2.clone(), new_p1.clone(), new_p2];

        // Negative control (before sunset): the sunset unit is still in force,
        // so both newer paragraphs are projected and the old edition is gone.
        let before = project_both_orders(&units, "2026-06-01");
        assert_eq!(
            unit_texts(&before),
            ["신 제10조 제1항", "신 제10조 제2항(일몰)"]
        );
        assert_eq!(before.shadowed_count, 2);
        assert_eq!(before.expired_count, 0);
        assert_eq!(before.not_yet_effective_count, 0);
        assert_eq!(before.indeterminate_end_count, 0);

        // Boundary as_of == to: the sunset unit is already expired.
        for as_of in ["2027-01-01", "2027-06-01"] {
            let p = project_both_orders(&units, as_of);
            assert_eq!(unit_texts(&p), ["신 제10조 제1항"], "{as_of}: {p:?}");
            assert_eq!(p.shadowed_count, 2, "{as_of}: {p:?}");
            assert_eq!(p.expired_count, 1, "{as_of}: {p:?}");
            assert_eq!(p.not_yet_effective_count, 0, "{as_of}: {p:?}");
            assert_eq!(p.indeterminate_end_count, 0, "{as_of}: {p:?}");
            assert!(
                p.get_unit(CorpusKind::Law, "LAW-A", "제10조", Some(2), None, None)
                    .is_none(),
                "{as_of}: old 제2항 must not resurrect: {p:?}"
            );
        }

        // Boundary control: an empty window [as_of, as_of) is expired in the
        // main loop, so the edition activity map must not read it as deferred.
        let empty_p2 = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(2),
            "신 제10조 제2항(빈 창)",
            Lifecycle::Live,
            "2027-01-01",
            Some("2027-01-01"),
        );
        let base = [old_p1, old_p2, new_p1, empty_p2];
        let p = project_both_orders(&base, "2027-01-01");
        assert_eq!(unit_texts(&p), ["신 제10조 제1항"], "{p:?}");
        assert_eq!(p.shadowed_count, 2);
        assert_eq!(p.expired_count, 1);
    }

    #[test]
    fn inv10_sunset_newer_edition_supersedes_bounded_window_old_paragraph() {
        // T2 (scenario B): the old edition's 제10조 제2항 is itself a bounded
        // window unit [2025-01-01, 2030-01-01) (e.g. a 부칙 expiry clause). It
        // is still suppressed by the newer edition's sunset unit once that
        // window ends.
        let old_p1 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(1),
            "구 제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let old_p2 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(2),
            "구 제10조 제2항(경계 창)",
            Lifecycle::Live,
            "2025-01-01",
            Some("2030-01-01"),
        );
        let new_p1 = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(1),
            "신 제10조 제1항",
            Lifecycle::Live,
            "2026-01-01",
            None,
        );
        let new_p2 = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(2),
            "신 제10조 제2항(일몰)",
            Lifecycle::Live,
            "2026-01-01",
            Some("2027-01-01"),
        );
        let units = [old_p1, old_p2, new_p1, new_p2];

        let before = project_both_orders(&units, "2026-06-01");
        assert_eq!(
            unit_texts(&before),
            ["신 제10조 제1항", "신 제10조 제2항(일몰)"]
        );
        assert_eq!(before.shadowed_count, 2);
        assert_eq!(before.expired_count, 0);

        for as_of in ["2027-01-01", "2027-06-01"] {
            let p = project_both_orders(&units, as_of);
            assert_eq!(unit_texts(&p), ["신 제10조 제1항"], "{as_of}: {p:?}");
            assert_eq!(p.shadowed_count, 2, "{as_of}: {p:?}");
            assert_eq!(p.expired_count, 1, "{as_of}: {p:?}");
        }
    }

    #[test]
    fn inv10_sunset_newer_edition_same_effective_date_still_supersedes_old_paragraph() {
        // T3 (scenario P): newer and older editions share one document
        // effective date (2025-01-01); the mst orders them (MST-1 < MST-2).
        let old_p1 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(1),
            "구 제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let old_p2 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(2),
            "구 제10조 제2항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let new_p1 = sunset_unit(
            "MST-2",
            "2025-01-01",
            Some(1),
            "신 제10조 제1항(동일 시행일)",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let new_p2 = sunset_unit(
            "MST-2",
            "2025-01-01",
            Some(2),
            "신 제10조 제2항(동일 시행일·일몰)",
            Lifecycle::Live,
            "2025-01-01",
            Some("2027-01-01"),
        );
        let units = [old_p1, old_p2, new_p1, new_p2];

        let before = project_both_orders(&units, "2026-06-01");
        assert_eq!(
            unit_texts(&before),
            [
                "신 제10조 제1항(동일 시행일)",
                "신 제10조 제2항(동일 시행일·일몰)"
            ]
        );
        assert_eq!(before.shadowed_count, 2);
        assert_eq!(before.expired_count, 0);

        for as_of in ["2027-01-01", "2027-06-01"] {
            let p = project_both_orders(&units, as_of);
            assert_eq!(
                unit_texts(&p),
                ["신 제10조 제1항(동일 시행일)"],
                "{as_of}: {p:?}"
            );
            assert_eq!(p.shadowed_count, 2, "{as_of}: {p:?}");
            assert_eq!(p.expired_count, 1, "{as_of}: {p:?}");
        }
    }

    #[test]
    fn inv10_sunset_expired_lifecycle_bounded_unit_does_not_defer_old_paragraph() {
        // T4 (scenario L2): the newer edition's sunset 제2항 carries the
        // Expired lifecycle label with a bounded window. Inside its window it
        // is still projected; once the window ends it must not defer the
        // coordinate and resurrect the old 제2항.
        let old_p1 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(1),
            "구 제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let old_p2 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(2),
            "구 제10조 제2항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let new_p1 = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(1),
            "신 제10조 제1항",
            Lifecycle::Live,
            "2026-01-01",
            None,
        );
        let new_p2 = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(2),
            "신 제10조 제2항(만료)",
            Lifecycle::Expired,
            "2026-01-01",
            Some("2027-01-01"),
        );
        let units = [old_p1, old_p2, new_p1, new_p2];

        let before = project_both_orders(&units, "2026-06-01");
        assert_eq!(
            unit_texts(&before),
            ["신 제10조 제1항", "신 제10조 제2항(만료)"]
        );
        assert_eq!(before.shadowed_count, 2);
        assert_eq!(before.expired_count, 0);

        for as_of in ["2027-01-01", "2027-06-01"] {
            let p = project_both_orders(&units, as_of);
            assert_eq!(unit_texts(&p), ["신 제10조 제1항"], "{as_of}: {p:?}");
            assert_eq!(p.shadowed_count, 2, "{as_of}: {p:?}");
            assert_eq!(p.expired_count, 1, "{as_of}: {p:?}");
        }
    }

    #[test]
    fn inv10_expired_only_newer_edition_does_not_shadow_old_edition_paragraphs() {
        // T5 (scenario C guard): the newer edition has ONLY the sunset 제2항 —
        // no effective unit at all. With has_effective_unit false it must not
        // shadow the old edition (both old paragraphs survive after sunset).
        let old_p1 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(1),
            "구 제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let old_p2 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(2),
            "구 제10조 제2항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let new_p2 = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(2),
            "신 제10조 제2항(일몰)",
            Lifecycle::Live,
            "2026-01-01",
            Some("2027-01-01"),
        );
        let units = [old_p1, old_p2, new_p2];

        for as_of in ["2027-01-01", "2027-06-01"] {
            let p = project_both_orders(&units, as_of);
            assert_eq!(
                unit_texts(&p),
                ["구 제10조 제1항", "구 제10조 제2항"],
                "{as_of}: {p:?}"
            );
            assert_eq!(p.shadowed_count, 0, "{as_of}: {p:?}");
            assert_eq!(p.expired_count, 1, "{as_of}: {p:?}");
        }

        // Negative control: inside the sunset unit's window the newer edition
        // is effective and does supersede the old edition as a whole snapshot.
        let inside = project_both_orders(&units, "2026-06-01");
        assert_eq!(unit_texts(&inside), ["신 제10조 제2항(일몰)"]);
        assert_eq!(inside.shadowed_count, 2);
        assert_eq!(inside.expired_count, 0);
    }

    #[test]
    fn inv10_deferred_newer_edition_coordinate_preserves_old_paragraph() {
        // T6 (scenarios F/O guard): a newer-edition coordinate starting after
        // as_of is deferred, so the old paragraph survives at that coordinate
        // even though the newer edition is otherwise effective.
        let old_p1 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(1),
            "구 제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let old_p2 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(2),
            "구 제10조 제2항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let new_p1 = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(1),
            "신 제10조 제1항",
            Lifecycle::Live,
            "2026-01-01",
            None,
        );
        let new_p2_deferred = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(2),
            "신 제10조 제2항(유예)",
            Lifecycle::Future,
            "2027-07-01",
            None,
        );
        let f_units = [old_p1.clone(), old_p2.clone(), new_p1, new_p2_deferred];

        let deferred = project_both_orders(&f_units, "2027-06-01");
        assert_eq!(deferred.units.len(), 2, "{deferred:?}");
        assert_eq!(
            deferred
                .get_unit(CorpusKind::Law, "LAW-A", "제10조", Some(1), None, None)
                .unwrap()
                .text,
            "신 제10조 제1항"
        );
        assert_eq!(
            deferred
                .get_unit(CorpusKind::Law, "LAW-A", "제10조", Some(2), None, None)
                .unwrap()
                .text,
            "구 제10조 제2항"
        );
        assert_eq!(deferred.shadowed_count, 1);
        assert_eq!(deferred.not_yet_effective_count, 1);
        assert_eq!(deferred.expired_count, 0);

        // Positive control: once the deferred date arrives the old 제2항 goes.
        let arrived = project_both_orders(&f_units, "2027-07-01");
        assert_eq!(
            unit_texts(&arrived),
            ["신 제10조 제1항", "신 제10조 제2항(유예)"]
        );
        assert_eq!(arrived.shadowed_count, 2);
        assert_eq!(arrived.not_yet_effective_count, 0);

        // O: the newer edition has only a not-yet-effective unit at all.
        let new_p1_not_yet = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(1),
            "신 제10조 제1항(미시행)",
            Lifecycle::Future,
            "2028-01-01",
            None,
        );
        let o_units = [old_p1, old_p2, new_p1_not_yet];
        let p = project_both_orders(&o_units, "2027-06-01");
        assert_eq!(unit_texts(&p), ["구 제10조 제1항", "구 제10조 제2항"]);
        assert_eq!(p.shadowed_count, 0);
        assert_eq!(p.not_yet_effective_count, 1);
        assert_eq!(p.expired_count, 0);
    }

    #[test]
    fn inv10_sunset_newer_edition_without_old_coordinate_is_noop() {
        // T7 (scenario D no-op): the old edition has no 제2항 to resurrect. The
        // sunset unit's expiry only drops that unit; the old 제1항 is still
        // superseded by the newer 제1항.
        let old_p1 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(1),
            "구 제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let new_p1 = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(1),
            "신 제10조 제1항",
            Lifecycle::Live,
            "2026-01-01",
            None,
        );
        let new_p2 = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(2),
            "신 제10조 제2항(일몰)",
            Lifecycle::Live,
            "2026-01-01",
            Some("2027-01-01"),
        );
        let units = [old_p1, new_p1, new_p2];

        let before = project_both_orders(&units, "2026-06-01");
        assert_eq!(
            unit_texts(&before),
            ["신 제10조 제1항", "신 제10조 제2항(일몰)"]
        );
        assert_eq!(before.shadowed_count, 1);
        assert_eq!(before.expired_count, 0);

        for as_of in ["2027-01-01", "2027-06-01"] {
            let p = project_both_orders(&units, as_of);
            assert_eq!(unit_texts(&p), ["신 제10조 제1항"], "{as_of}: {p:?}");
            assert_eq!(p.shadowed_count, 1, "{as_of}: {p:?}");
            assert_eq!(p.expired_count, 1, "{as_of}: {p:?}");
        }
    }

    #[test]
    fn inv10_sunset_with_newer_edition_tombstone_paths_unchanged() {
        // T8 (scenarios E/K/H guard): the open-ended tombstone paths of the
        // newer edition are untouched by the sunset fix.
        let old_p1 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(1),
            "구 제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let old_p2 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(2),
            "구 제10조 제2항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let new_p1 = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(1),
            "신 제10조 제1항",
            Lifecycle::Live,
            "2026-01-01",
            None,
        );

        // E: newer edition deletes 제2항 with an open-ended tombstone.
        let e_p2 = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(2),
            "신 제10조 제2항 삭제 표지",
            Lifecycle::Deleted,
            "2026-01-01",
            None,
        );
        let e = project_both_orders(
            &[old_p1.clone(), old_p2.clone(), new_p1.clone(), e_p2],
            "2027-06-01",
        );
        assert_eq!(unit_texts(&e), ["신 제10조 제1항"]);
        assert_eq!(e.shadowed_count, 2);
        assert_eq!(e.indeterminate_end_count, 1);
        assert_eq!(e.expired_count, 0);
        assert_eq!(e.not_yet_effective_count, 0);

        // K: newer edition expires 제2항 with an open-ended tombstone.
        let k_p2 = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(2),
            "신 제10조 제2항 만료 표지",
            Lifecycle::Expired,
            "2026-01-01",
            None,
        );
        let k = project_both_orders(
            &[old_p1.clone(), old_p2.clone(), new_p1, k_p2],
            "2027-06-01",
        );
        assert_eq!(unit_texts(&k), ["신 제10조 제1항"]);
        assert_eq!(k.shadowed_count, 2);
        assert_eq!(k.indeterminate_end_count, 1);
        assert_eq!(k.expired_count, 0);
        assert_eq!(k.not_yet_effective_count, 0);

        // H: newer edition deletes the whole article (root tombstone).
        let h_root = sunset_unit(
            "MST-2",
            "2026-01-01",
            None,
            "신 제10조 삭제 표지",
            Lifecycle::Deleted,
            "2026-01-01",
            None,
        );
        let h = project_both_orders(&[old_p1, old_p2, h_root], "2027-06-01");
        assert!(h.units.is_empty(), "{h:?}");
        assert_eq!(h.shadowed_count, 2);
        assert_eq!(h.indeterminate_end_count, 1);
        assert_eq!(h.expired_count, 0);
        assert_eq!(h.not_yet_effective_count, 0);
    }

    #[test]
    fn inv10_snapshot_prefixed_raw_id_tie_breaks_deterministically() {
        // BLK-1: two units identical in every field except the literal
        // DocUid.raw_id (current vs upcoming snapshot prefix, same mst/eff_date/
        // from/text/envelope) share one logical coordinate. winner_rank must
        // cover raw_id so both input orders pick the same winner (INV-06).
        let current = unit_at(
            CorpusKind::Law,
            "EFLAW_CURRENT_123_M1",
            "M1",
            "2025-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "동일 본문 제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let upcoming = unit_at(
            CorpusKind::Law,
            "EFLAW_UPCOMING_123_M1",
            "M1",
            "2025-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "동일 본문 제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        for as_of in ["2026-01-01", "2027-06-01"] {
            let p = project_both_orders(&[current.clone(), upcoming.clone()], as_of);
            assert_eq!(p.units.len(), 1, "{as_of}: {p:?}");
            assert_eq!(p.shadowed_count, 1, "{as_of}: {p:?}");
            assert_eq!(
                p.units[0].coord.0.raw_id, "EFLAW_UPCOMING_123_M1",
                "{as_of}: {p:?}"
            );
            assert_eq!(
                p.get_unit(CorpusKind::Law, "123", "제10조", Some(1), None, None)
                    .unwrap()
                    .coord
                    .0
                    .raw_id,
                "EFLAW_UPCOMING_123_M1"
            );
        }

        // Negative control: when a higher-ranked field differs (text), that
        // field still decides and the raw_id tie-breaker is not reached.
        let current_b = unit_at(
            CorpusKind::Law,
            "EFLAW_CURRENT_123_M1",
            "M1",
            "2025-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "나 본문 제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let upcoming_a = unit_at(
            CorpusKind::Law,
            "EFLAW_UPCOMING_123_M1",
            "M1",
            "2025-01-01",
            "제10조",
            Some(1),
            None,
            None,
            "가 본문 제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let p = project_both_orders(&[current_b, upcoming_a], "2026-01-01");
        assert_eq!(p.units.len(), 1, "{p:?}");
        assert_eq!(p.shadowed_count, 1);
        assert_eq!(p.units[0].coord.0.raw_id, "EFLAW_CURRENT_123_M1");
        assert_eq!(p.units[0].text, "나 본문 제10조 제1항");
    }

    #[test]
    fn inv10_sunset_gap_with_future_reenactment_does_not_resurrect_old_paragraph() {
        // BLK-1 (INV-10 positive + negative control): the same newer edition
        // carries a sunset unit [2026-01-01, 2027-01-01) AND a future
        // re-enactment [2028-01-01, ∞) at 제10조 제2항. In the 2027~2028 gap
        // the future unit must not be misread as a pre-first-effect addendum
        // deferral: the coordinate already took effect in this edition and
        // sunset, so the old edition's 제2항 stays superseded.
        let old_p1 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(1),
            "구 제10조 제1항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let old_p2 = sunset_unit(
            "MST-1",
            "2025-01-01",
            Some(2),
            "구 제10조 제2항",
            Lifecycle::Live,
            "2025-01-01",
            None,
        );
        let new_p1 = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(1),
            "신 제10조 제1항",
            Lifecycle::Live,
            "2026-01-01",
            None,
        );
        let new_p2_sunset = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(2),
            "신 제10조 제2항(일몰)",
            Lifecycle::Live,
            "2026-01-01",
            Some("2027-01-01"),
        );
        let new_p2_reenact = sunset_unit(
            "MST-2",
            "2026-01-01",
            Some(2),
            "신 제10조 제2항(재시행)",
            Lifecycle::Future,
            "2028-01-01",
            None,
        );
        let units = [
            old_p1.clone(),
            old_p2.clone(),
            new_p1.clone(),
            new_p2_sunset,
            new_p2_reenact.clone(),
        ];

        // 1) during sunset window: both newer paragraphs are in force.
        let during = project_both_orders(&units, "2026-06-01");
        assert_eq!(
            unit_texts(&during),
            ["신 제10조 제1항", "신 제10조 제2항(일몰)"]
        );
        assert_eq!(during.shadowed_count, 2);
        assert_eq!(during.not_yet_effective_count, 1);
        assert_eq!(during.expired_count, 0);
        assert_eq!(during.indeterminate_end_count, 0);

        // 2) gap (boundary as_of == to and inside the gap): only the newer
        // 제1항 remains; the old 제2항 must not resurrect.
        for as_of in ["2027-01-01", "2027-06-01"] {
            let gap = project_both_orders(&units, as_of);
            assert_eq!(unit_texts(&gap), ["신 제10조 제1항"], "{as_of}: {gap:?}");
            assert_eq!(gap.shadowed_count, 2, "{as_of}: {gap:?}");
            assert_eq!(gap.not_yet_effective_count, 1, "{as_of}: {gap:?}");
            assert_eq!(gap.expired_count, 1, "{as_of}: {gap:?}");
            assert_eq!(gap.indeterminate_end_count, 0, "{as_of}: {gap:?}");
            assert!(
                gap.get_unit(CorpusKind::Law, "LAW-A", "제10조", Some(2), None, None)
                    .is_none(),
                "{as_of}: old 제2항 must not resurrect in the gap: {gap:?}"
            );
        }

        // 3) re-enactment (boundary as_of == from and after): the newer 제2항
        // returns from the future unit.
        for as_of in ["2028-01-01", "2028-06-01"] {
            let after = project_both_orders(&units, as_of);
            assert_eq!(
                unit_texts(&after),
                ["신 제10조 제1항", "신 제10조 제2항(재시행)"],
                "{as_of}: {after:?}"
            );
            assert_eq!(after.shadowed_count, 2, "{as_of}: {after:?}");
            assert_eq!(after.not_yet_effective_count, 0, "{as_of}: {after:?}");
            assert_eq!(after.expired_count, 1, "{as_of}: {after:?}");
            assert_eq!(after.indeterminate_end_count, 0, "{as_of}: {after:?}");
        }

        // Negative control: drop the sunset unit so the newer edition has no
        // past/expired unit at 제2항 — a pure addendum deferral. The future
        // unit still defers supersession and the old 제2항 is preserved until
        // the deferred date arrives.
        let deferred_units = [old_p1, old_p2, new_p1, new_p2_reenact];
        let deferred = project_both_orders(&deferred_units, "2027-06-01");
        assert_eq!(deferred.units.len(), 2, "{deferred:?}");
        assert_eq!(
            deferred
                .get_unit(CorpusKind::Law, "LAW-A", "제10조", Some(1), None, None)
                .unwrap()
                .text,
            "신 제10조 제1항"
        );
        assert_eq!(
            deferred
                .get_unit(CorpusKind::Law, "LAW-A", "제10조", Some(2), None, None)
                .unwrap()
                .text,
            "구 제10조 제2항"
        );
        assert_eq!(deferred.shadowed_count, 1);
        assert_eq!(deferred.not_yet_effective_count, 1);
        assert_eq!(deferred.expired_count, 0);
        assert_eq!(deferred.indeterminate_end_count, 0);

        let arrived = project_both_orders(&deferred_units, "2028-01-01");
        assert_eq!(
            unit_texts(&arrived),
            ["신 제10조 제1항", "신 제10조 제2항(재시행)"]
        );
        assert_eq!(arrived.shadowed_count, 2);
        assert_eq!(arrived.not_yet_effective_count, 0);
        assert_eq!(arrived.expired_count, 0);
    }

    /// Fixture for the never-effective-window family (validNB-1): a newer
    /// edition (MST-2) is in force at 제10조 제1항 and carries, at 제10조 제2항,
    /// a window `[2027-01-01, never_to)` that was never in force on any date
    /// plus a future re-enactment `[2028-01-01, ∞)`.
    fn never_effective_window_fixture(never_to: &str) -> Vec<AstUnit> {
        vec![
            sunset_unit(
                "MST-1",
                "2025-01-01",
                Some(1),
                "구 제10조 제1항",
                Lifecycle::Live,
                "2025-01-01",
                None,
            ),
            sunset_unit(
                "MST-1",
                "2025-01-01",
                Some(2),
                "구 제10조 제2항",
                Lifecycle::Live,
                "2025-01-01",
                None,
            ),
            sunset_unit(
                "MST-2",
                "2026-01-01",
                Some(1),
                "신 제10조 제1항",
                Lifecycle::Live,
                "2026-01-01",
                None,
            ),
            sunset_unit(
                "MST-2",
                "2026-01-01",
                Some(2),
                "신 제10조 제2항(무효 창)",
                Lifecycle::Live,
                "2027-01-01",
                Some(never_to),
            ),
            sunset_unit(
                "MST-2",
                "2026-01-01",
                Some(2),
                "신 제10조 제2항(재시행)",
                Lifecycle::Future,
                "2028-01-01",
                None,
            ),
        ]
    }

    /// A window that was never in force must not count as "the edition took
    /// effect at this coordinate and then sunset": with a future unit at the
    /// same coordinate it is a pure addendum deferral, so the old edition's
    /// 제2항 stays visible until the deferred date arrives. A normal sunset
    /// (`from < to`) at the same coordinate is the positive control and does
    /// supersede the old 제2항 in the gap.
    fn assert_never_effective_window_does_not_supersede(never_to: &str) {
        let units = never_effective_window_fixture(never_to);

        // 1) During the newer 제1항's force: the future 제2항 defers only, so
        // the old 제2항 is still shown.
        let during = project_both_orders(&units, "2026-06-01");
        assert_eq!(
            unit_texts(&during),
            ["구 제10조 제2항", "신 제10조 제1항"],
            "{during:?}"
        );
        assert_eq!(during.shadowed_count, 1, "{during:?}");
        assert_eq!(during.not_yet_effective_count, 2, "{during:?}");
        assert_eq!(during.expired_count, 0, "{during:?}");
        assert_eq!(during.indeterminate_end_count, 0, "{during:?}");

        // 2) Gap at/after the never-effective window's `to`: the old 제2항
        // must be preserved, exactly like a pure addendum deferral.
        for as_of in ["2027-01-01", "2027-06-01"] {
            let gap = project_both_orders(&units, as_of);
            assert_eq!(
                unit_texts(&gap),
                ["구 제10조 제2항", "신 제10조 제1항"],
                "{as_of}: {gap:?}"
            );
            assert_eq!(gap.shadowed_count, 1, "{as_of}: {gap:?}");
            assert_eq!(gap.not_yet_effective_count, 1, "{as_of}: {gap:?}");
            assert_eq!(gap.expired_count, 1, "{as_of}: {gap:?}");
            assert_eq!(gap.indeterminate_end_count, 0, "{as_of}: {gap:?}");
            assert_eq!(
                gap.get_unit(CorpusKind::Law, "LAW-A", "제10조", Some(2), None, None)
                    .unwrap()
                    .text,
                "구 제10조 제2항",
                "{as_of}: {gap:?}"
            );
        }

        // 3) Re-enactment: the future unit takes over and the old 제2항 is
        // superseded again.
        for as_of in ["2028-01-01", "2028-06-01"] {
            let after = project_both_orders(&units, as_of);
            assert_eq!(
                unit_texts(&after),
                ["신 제10조 제1항", "신 제10조 제2항(재시행)"],
                "{as_of}: {after:?}"
            );
            assert_eq!(after.shadowed_count, 2, "{as_of}: {after:?}");
            assert_eq!(after.not_yet_effective_count, 0, "{as_of}: {after:?}");
            assert_eq!(after.expired_count, 1, "{as_of}: {after:?}");
            assert_eq!(after.indeterminate_end_count, 0, "{as_of}: {after:?}");
        }

        // 4) Positive control: a normal sunset `[2027-01-01, 2027-04-01)` at
        // the same coordinate did take effect and sunset, so the old 제2항
        // stays superseded in the gap.
        let positive = never_effective_window_fixture("2027-04-01");
        let gap = project_both_orders(&positive, "2027-06-01");
        assert_eq!(unit_texts(&gap), ["신 제10조 제1항"], "{gap:?}");
        assert_eq!(gap.shadowed_count, 2, "{gap:?}");
        assert_eq!(gap.not_yet_effective_count, 1, "{gap:?}");
        assert_eq!(gap.expired_count, 1, "{gap:?}");
        assert_eq!(gap.indeterminate_end_count, 0, "{gap:?}");
        assert!(
            gap.get_unit(CorpusKind::Law, "LAW-A", "제10조", Some(2), None, None)
                .is_none(),
            "normal sunset must keep the old 제2항 superseded in the gap: {gap:?}"
        );
    }

    #[test]
    fn inv10_zero_length_newer_unit_with_future_unit_preserves_old_paragraph_in_gap() {
        // validNB-1 (from == to): a zero-length unit [2027-01-01, 2027-01-01)
        // was never in force on any date, so it must not cancel the future
        // unit's deferral and shadow the old paragraph in the gap.
        assert_never_effective_window_does_not_supersede("2027-01-01");
    }

    #[test]
    fn inv10_inverted_window_newer_unit_with_future_unit_preserves_old_paragraph_in_gap() {
        // validNB-1 (from > to): an inverted window [2027-01-01, 2026-01-01)
        // was never in force on any date, so it must not cancel the future
        // unit's deferral and shadow the old paragraph in the gap.
        assert_never_effective_window_does_not_supersede("2026-01-01");
    }
}
