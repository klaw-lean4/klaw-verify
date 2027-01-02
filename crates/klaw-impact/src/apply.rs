use std::collections::{BTreeMap, BTreeSet};

use klaw_spec::{
    AstUnit, CalendarDate, DocRole, FindingGrade, FindingRecord, LegislativePatch, Lifecycle,
    PartialAmendOp, ScopeEnvelope, UnitCoord, ValidWindow,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{format_coord, make_finding, sort_findings, OrdUnitCoord};

/// Rule ID emitted when `ReplaceSpan` cannot locate `old_span` in the target unit text.
pub const RULE_SPAN_MISMATCH: &str = "M4-SPAN-MISMATCH";

/// Errors returned when a legislative patch cannot be applied structurally.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PatchApplyError {
    #[error("cannot insert or renumber into already-live coordinate: {}", format_coord(.0))]
    DuplicateLiveCoord(Box<UnitCoord>),

    #[error("target coordinate not found in corpus: {}", format_coord(.0))]
    TargetNotFound(Box<UnitCoord>),

    #[error("cannot renumber non-live coordinate: {}", format_coord(.0))]
    SourceNotLive(Box<UnitCoord>),
}

/// Deterministic post-patch corpus state and blast-radius tracking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchedCorpus {
    /// All AST units in canonical coordinate order, including `Lifecycle::Deleted` provenance (`INV-02`).
    pub units: Vec<AstUnit>,
    /// Blast-radius slice of all coordinates touched by the patch.
    pub dirty_coords: BTreeSet<OrdUnitCoord>,
    /// Coordinates transitioned to `Lifecycle::Deleted` by `DeleteUnit` or `RenumberUnit`.
    pub deleted_coords: BTreeSet<OrdUnitCoord>,
    /// Mapping from old coordinate to new coordinate for `RenumberUnit` operations.
    pub renumbered_map: BTreeMap<OrdUnitCoord, UnitCoord>,
    /// Coordinates explicitly updated inside a `CrossLawAddendumPatch`.
    pub cross_law_patched_coords: BTreeSet<OrdUnitCoord>,
    /// Coordinates covered by a `TransitionalCondition`.
    pub transitional_covered_coords: BTreeSet<OrdUnitCoord>,
    /// Coordinates whose text was inserted or modified (`InsertUnit` / `ReplaceSpan`).
    pub inserted_or_replaced_coords: BTreeSet<OrdUnitCoord>,
    /// Structured non-fatal patch application diagnostics (e.g. `M4-SPAN-MISMATCH`).
    pub diagnostics: Vec<FindingRecord>,
}

impl PatchedCorpus {
    /// Looks up a unit by coordinate.
    pub fn get(&self, coord: &UnitCoord) -> Option<&AstUnit> {
        let key = OrdUnitCoord(coord.clone());
        self.units
            .binary_search_by(|u| OrdUnitCoord(u.coord.clone()).cmp(&key))
            .ok()
            .map(|idx| &self.units[idx])
    }
}

/// Deterministically applies a `LegislativePatch` to a baseline slice of `AstUnit`s.
pub fn apply_legislative_patch(
    baseline: &[AstUnit],
    patch: &LegislativePatch,
) -> Result<PatchedCorpus, PatchApplyError> {
    let mut unit_map: BTreeMap<OrdUnitCoord, AstUnit> = BTreeMap::new();
    for unit in baseline {
        unit_map.insert(OrdUnitCoord(unit.coord.clone()), unit.clone());
    }

    let mut dirty_coords = BTreeSet::new();
    let mut deleted_coords = BTreeSet::new();
    let mut renumbered_map = BTreeMap::new();
    let mut cross_law_patched_coords = BTreeSet::new();
    let mut transitional_covered_coords = BTreeSet::new();
    let mut inserted_or_replaced_coords = BTreeSet::new();
    let mut diagnostics = Vec::new();

    match patch {
        LegislativePatch::EnactLaw { .. } => {
            // Enacting a new law without explicit unit operations leaves baseline units intact.
        }
        LegislativePatch::FullAmendLaw {
            doc,
            effective_date,
            ..
        } => {
            // Mark all existing live units of the target doc as Deleted (preserving provenance per INV-02).
            for (key, unit) in unit_map.iter_mut() {
                if &unit.coord.0 == doc && unit.envelope.lifecycle == Lifecycle::Live {
                    unit.envelope.lifecycle = Lifecycle::Deleted;
                    if *effective_date >= unit.envelope.valid_window.from {
                        unit.envelope.valid_window.to = Some(*effective_date);
                    }
                    dirty_coords.insert(key.clone());
                    deleted_coords.insert(key.clone());
                }
            }
        }
        LegislativePatch::PartialAmendOp {
            effective_date,
            operations,
            ..
        } => {
            let mut ctx = ApplyContext {
                unit_map: &mut unit_map,
                effective_date: *effective_date,
                in_cross_law_addendum: false,
                dirty_coords: &mut dirty_coords,
                deleted_coords: &mut deleted_coords,
                renumbered_map: &mut renumbered_map,
                cross_law_patched_coords: &mut cross_law_patched_coords,
                transitional_covered_coords: &mut transitional_covered_coords,
                inserted_or_replaced_coords: &mut inserted_or_replaced_coords,
                diagnostics: &mut diagnostics,
            };
            for op in operations {
                apply_op(&mut ctx, op)?;
            }
        }
    }

    sort_findings(&mut diagnostics);
    let units = unit_map.into_values().collect();

    Ok(PatchedCorpus {
        units,
        dirty_coords,
        deleted_coords,
        renumbered_map,
        cross_law_patched_coords,
        transitional_covered_coords,
        inserted_or_replaced_coords,
        diagnostics,
    })
}

struct ApplyContext<'a> {
    unit_map: &'a mut BTreeMap<OrdUnitCoord, AstUnit>,
    effective_date: CalendarDate,
    in_cross_law_addendum: bool,
    dirty_coords: &'a mut BTreeSet<OrdUnitCoord>,
    deleted_coords: &'a mut BTreeSet<OrdUnitCoord>,
    renumbered_map: &'a mut BTreeMap<OrdUnitCoord, UnitCoord>,
    cross_law_patched_coords: &'a mut BTreeSet<OrdUnitCoord>,
    transitional_covered_coords: &'a mut BTreeSet<OrdUnitCoord>,
    inserted_or_replaced_coords: &'a mut BTreeSet<OrdUnitCoord>,
    diagnostics: &'a mut Vec<FindingRecord>,
}

fn apply_op(ctx: &mut ApplyContext<'_>, op: &PartialAmendOp) -> Result<(), PatchApplyError> {
    match op {
        PartialAmendOp::InsertUnit { target, text } => {
            let key = OrdUnitCoord(target.clone());
            if let Some(existing) = ctx.unit_map.get(&key) {
                if existing.envelope.lifecycle == Lifecycle::Live {
                    return Err(PatchApplyError::DuplicateLiveCoord(Box::new(
                        target.clone(),
                    )));
                }
            }
            let unit = AstUnit {
                coord: target.clone(),
                heading: None,
                text: text.clone(),
                envelope: ScopeEnvelope {
                    lifecycle: Lifecycle::Live,
                    doc_role: DocRole::PrimaryNorm,
                    hierarchy_level: 1,
                    norm_semantic_enabled: true,
                    is_context_skeleton: false,
                    valid_window: ValidWindow {
                        from: ctx.effective_date,
                        to: None,
                    },
                },
            };
            ctx.unit_map.insert(key.clone(), unit);
            ctx.dirty_coords.insert(key.clone());
            ctx.inserted_or_replaced_coords.insert(key.clone());
            if ctx.in_cross_law_addendum {
                ctx.cross_law_patched_coords.insert(key);
            }
            Ok(())
        }
        PartialAmendOp::DeleteUnit { target } => {
            let key = OrdUnitCoord(target.clone());
            let unit = ctx
                .unit_map
                .get_mut(&key)
                .ok_or_else(|| PatchApplyError::TargetNotFound(Box::new(target.clone())))?;
            // Preserve provenance by marking Deleted rather than removing (INV-02).
            unit.envelope.lifecycle = Lifecycle::Deleted;
            if ctx.effective_date >= unit.envelope.valid_window.from {
                unit.envelope.valid_window.to = Some(ctx.effective_date);
            }
            ctx.dirty_coords.insert(key.clone());
            ctx.deleted_coords.insert(key.clone());
            if ctx.in_cross_law_addendum {
                ctx.cross_law_patched_coords.insert(key);
            }
            Ok(())
        }
        PartialAmendOp::ReplaceSpan {
            target,
            old_span,
            new_span,
        } => {
            let key = OrdUnitCoord(target.clone());
            let unit = ctx
                .unit_map
                .get_mut(&key)
                .ok_or_else(|| PatchApplyError::TargetNotFound(Box::new(target.clone())))?;
            ctx.dirty_coords.insert(key.clone());
            if old_span.is_empty() || !unit.text.contains(old_span.as_str()) {
                let finding = make_finding(
                    RULE_SPAN_MISMATCH,
                    FindingGrade::A,
                    target.clone(),
                    vec![],
                    format!(
                        "ReplaceSpan old_span {:?} not found in {}",
                        old_span,
                        format_coord(target)
                    ),
                );
                ctx.diagnostics.push(finding);
                return Ok(());
            }
            unit.text = unit.text.replacen(old_span.as_str(), new_span.as_str(), 1);
            ctx.inserted_or_replaced_coords.insert(key.clone());
            if ctx.in_cross_law_addendum {
                ctx.cross_law_patched_coords.insert(key);
            }
            Ok(())
        }
        PartialAmendOp::RenumberUnit { from, to } => {
            let from_key = OrdUnitCoord(from.clone());
            let to_key = OrdUnitCoord(to.clone());

            let source_snapshot = ctx
                .unit_map
                .get(&from_key)
                .ok_or_else(|| PatchApplyError::TargetNotFound(Box::new(from.clone())))?
                .clone();
            if source_snapshot.envelope.lifecycle != Lifecycle::Live {
                return Err(PatchApplyError::SourceNotLive(Box::new(from.clone())));
            }
            if let Some(existing_to) = ctx.unit_map.get(&to_key) {
                if existing_to.envelope.lifecycle == Lifecycle::Live {
                    return Err(PatchApplyError::DuplicateLiveCoord(Box::new(to.clone())));
                }
            }

            // Mark `from` as Deleted (preserving provenance per INV-02) and insert Live `to`.
            if let Some(from_unit) = ctx.unit_map.get_mut(&from_key) {
                from_unit.envelope.lifecycle = Lifecycle::Deleted;
                if ctx.effective_date >= from_unit.envelope.valid_window.from {
                    from_unit.envelope.valid_window.to = Some(ctx.effective_date);
                }
            }

            let mut new_unit = source_snapshot;
            new_unit.coord = to.clone();
            new_unit.envelope.lifecycle = Lifecycle::Live;
            new_unit.envelope.valid_window = ValidWindow {
                from: ctx.effective_date,
                to: None,
            };
            ctx.unit_map.insert(to_key.clone(), new_unit);

            ctx.dirty_coords.insert(from_key.clone());
            ctx.dirty_coords.insert(to_key.clone());
            ctx.deleted_coords.insert(from_key.clone());
            ctx.renumbered_map.insert(from_key.clone(), to.clone());
            if ctx.in_cross_law_addendum {
                ctx.cross_law_patched_coords.insert(from_key);
                ctx.cross_law_patched_coords.insert(to_key);
            }
            Ok(())
        }
        PartialAmendOp::CrossLawAddendumPatch { ops, .. } => {
            let prev = ctx.in_cross_law_addendum;
            ctx.in_cross_law_addendum = true;
            for nested in ops {
                apply_op(ctx, nested)?;
            }
            ctx.in_cross_law_addendum = prev;
            Ok(())
        }
        PartialAmendOp::TransitionalCondition { target, .. } => {
            let key = OrdUnitCoord(target.clone());
            ctx.dirty_coords.insert(key.clone());
            ctx.transitional_covered_coords.insert(key);
            Ok(())
        }
    }
}
