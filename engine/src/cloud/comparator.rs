//! Staged comparator + plan builder.
//!
//! Stage 1 is metadata only (relative path / size / mtime from the
//! bounded recursive scans). Stage 2 hashes ONLY candidates that are
//! changed or ambiguous against the manifest baseline:
//! - size differs from baseline -> changed, no pre-hash needed;
//! - size same, mtime same -> unchanged, no hash;
//! - size same, mtime differs -> hash to confirm (mtime is unreliable
//!   across SAF providers / FAT / clock changes);
//! - both sides present with no baseline, or both changed -> hash
//!   both to tell "same content" from a real conflict.
//! `newest` only wins when mtimes differ by more than
//! [`NEWEST_THRESHOLD_SECS`]; inside the threshold (clock skew) the
//! file becomes a pending conflict instead of a guess.

use super::backend::{CloudError, FileMeta, Scan};
use super::conflict::PendingConflict;
use super::manifest::ManifestEntry;
use super::{ConflictPolicy, DeletionPolicy, Direction, SyncPair};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub const NEWEST_THRESHOLD_SECS: i64 = 2;

#[derive(Debug, Clone, Serialize)]
pub struct PlanItem {
    pub path: String,
    /// "a" (source root) | "b" (dest root) | "both"
    pub side: String,
    pub size: u64,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub enum Op {
    Copy { from_a: bool, rel: String, dest_rel: String, kind: &'static str, size: u64 },
    /// keep_both: copy `from_a` side's version to a conflict name on
    /// the other side; neither original is overwritten.
    CopyConflictBoth { from_a: bool, rel: String, size: u64, a_hash: String, b_hash: String },
    Delete { on_a: bool, rel: String },
    Move { on_a: bool, from: String, to: String },
    /// Write/refresh the baseline without touching files (adopt equal
    /// content, record diverged/kept-both/delete-suppressed state,
    /// or absorb mtime drift after a confirming hash).
    Adopt { entry: ManifestEntry },
    RemoveManifest { rel: String },
    Conflict { conflict: PendingConflict },
    Skip { rel: String, reason: String },
}

#[derive(Debug, Default, Serialize)]
pub struct Plan {
    pub add: Vec<PlanItem>,
    pub update: Vec<PlanItem>,
    pub delete: Vec<PlanItem>,
    pub conflict: Vec<PlanItem>,
    pub skip: Vec<PlanItem>,
    pub moves: Vec<PlanItem>,
    pub truncated: bool,
    pub invalid: Vec<String>,
    #[serde(skip)]
    pub ops: Vec<Op>,
}

impl Plan {
    pub fn total_bytes(&self) -> u64 {
        self.add.iter().chain(&self.update).map(|i| i.size).sum()
    }
    pub fn actionable_files(&self) -> usize {
        self.ops
            .iter()
            .filter(|o| matches!(o, Op::Copy { .. } | Op::CopyConflictBoth { .. } | Op::Delete { .. } | Op::Move { .. }))
            .count()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum SideState {
    Absent,
    Added,
    Unchanged,
    Changed,
    Deleted,
}

pub struct Comparator<'a> {
    pair: &'a SyncPair,
    scan_a: &'a Scan,
    scan_b: &'a Scan,
    manifest: &'a BTreeMap<String, ManifestEntry>,
    hash_a: &'a mut dyn FnMut(&str) -> Result<String, CloudError>,
    hash_b: &'a mut dyn FnMut(&str) -> Result<String, CloudError>,
    hash_cache: HashMap<(bool, String), String>,
    now: i64,
}

impl<'a> Comparator<'a> {
    pub fn new(
        pair: &'a SyncPair,
        scan_a: &'a Scan,
        scan_b: &'a Scan,
        manifest: &'a BTreeMap<String, ManifestEntry>,
        hash_a: &'a mut dyn FnMut(&str) -> Result<String, CloudError>,
        hash_b: &'a mut dyn FnMut(&str) -> Result<String, CloudError>,
        now: i64,
    ) -> Self {
        Self { pair, scan_a, scan_b, manifest, hash_a, hash_b, hash_cache: HashMap::new(), now }
    }

    fn hash(&mut self, is_a: bool, rel: &str) -> Result<String, CloudError> {
        if let Some(h) = self.hash_cache.get(&(is_a, rel.to_string())) {
            return Ok(h.clone());
        }
        let h = if is_a { (self.hash_a)(rel)? } else { (self.hash_b)(rel)? };
        self.hash_cache.insert((is_a, rel.to_string()), h.clone());
        Ok(h)
    }

    fn side_state(&mut self, is_a: bool, rel: &str) -> Result<SideState, CloudError> {
        let scan = if is_a { self.scan_a } else { self.scan_b };
        let meta = scan.files.get(rel);
        let base = self.manifest.get(rel);
        match (meta, base) {
            (None, None) => Ok(SideState::Absent),
            (Some(_), None) => Ok(SideState::Added),
            (None, Some(_)) => Ok(SideState::Deleted),
            (Some(m), Some(b)) => {
                if m.size != b.side_size(is_a) {
                    return Ok(SideState::Changed);
                }
                if m.mtime == b.side_mtime(is_a) {
                    return Ok(SideState::Unchanged);
                }
                // Same size, different mtime: hash confirms.
                let h = self.hash(is_a, rel)?;
                Ok(if h == b.side_hash(is_a) { SideState::Unchanged } else { SideState::Changed })
            }
        }
    }

    fn meta(&self, is_a: bool, rel: &str) -> Option<FileMeta> {
        let scan = if is_a { self.scan_a } else { self.scan_b };
        scan.files.get(rel).copied()
    }

    pub fn build(mut self) -> Result<Plan, CloudError> {
        let mut invalid = self.scan_a.invalid.clone();
        invalid.extend(self.scan_b.invalid.iter().cloned());
        let mut plan = Plan {
            truncated: self.scan_a.truncated || self.scan_b.truncated,
            invalid,
            ..Default::default()
        };
        for i in 0..plan.invalid.len() {
            let rel = plan.invalid[i].clone();
            plan.skip.push(PlanItem { path: rel.clone(), side: "both".into(), size: 0, reason: "invalid_name_or_symlink".into() });
            plan.ops.push(Op::Skip { rel, reason: "invalid_name_or_symlink".into() });
        }

        // Case-insensitive collisions: two distinct exact paths that
        // fold to the same lowercase path (within a side, or across
        // sides) must never overwrite each other on case-insensitive
        // filesystems/providers.
        let mut folded: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for rel in self
            .scan_a
            .files
            .keys()
            .chain(self.scan_b.files.keys())
            .chain(self.manifest.keys())
        {
            folded.entry(rel.to_lowercase()).or_default().insert(rel.clone());
        }
        let mut collided: BTreeSet<String> = BTreeSet::new();
        for (_fold, exacts) in folded.iter().filter(|(_, e)| e.len() > 1) {
            for rel in exacts {
                collided.insert(rel.clone());
            }
        }
        for rel in &collided {
            let conflict = self.make_conflict(rel, "case_collision", None, None);
            plan.conflict.push(PlanItem {
                path: rel.clone(),
                side: "both".into(),
                size: self.meta(true, rel).or_else(|| self.meta(false, rel)).map(|m| m.size).unwrap_or(0),
                reason: "case_collision".into(),
            });
            plan.ops.push(Op::Conflict { conflict });
        }

        let mut paths: BTreeSet<String> = BTreeSet::new();
        paths.extend(self.scan_a.files.keys().cloned());
        paths.extend(self.scan_b.files.keys().cloned());
        paths.extend(self.manifest.keys().cloned());
        for rel in &collided {
            paths.remove(rel);
        }

        // Rename detection (simple, safe): a path deleted on the
        // propagating side + a path added there with the same size
        // and hash as the baseline, while the other side still holds
        // the old path unchanged -> move on the other side. Anything
        // doubtful falls through to copy+keep.
        let consumed = self.detect_renames(&mut plan, &paths)?;

        for rel in &paths {
            if consumed.contains(rel) {
                continue;
            }
            self.decide(&mut plan, rel)?;
        }
        Ok(plan)
    }

    fn detect_renames(
        &mut self,
        plan: &mut Plan,
        paths: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>, CloudError> {
        let mut consumed = BTreeSet::new();
        // (renamed_on_a, direction_allows_propagation)
        for renamed_on_a in [true, false] {
            let allowed = if renamed_on_a {
                self.pair.direction.allows_a_to_b()
            } else {
                self.pair.direction.allows_b_to_a()
            };
            if !allowed {
                continue;
            }
            let deleted: Vec<String> = paths
                .iter()
                .filter(|rel| {
                    self.manifest.contains_key(*rel)
                        && self.meta(renamed_on_a, rel).is_none()
                        && self.meta(!renamed_on_a, rel).is_some()
                })
                .cloned()
                .collect();
            let added: Vec<String> = paths
                .iter()
                .filter(|rel| {
                    !self.manifest.contains_key(*rel)
                        && self.meta(renamed_on_a, rel).is_some()
                        && self.meta(!renamed_on_a, rel).is_none()
                })
                .cloned()
                .collect();
            for old in &deleted {
                if consumed.contains(old) {
                    continue;
                }
                let base = self.manifest.get(old).unwrap().clone();
                // Other side must still hold the old file unchanged.
                if self.side_state(!renamed_on_a, old)? != SideState::Unchanged {
                    continue;
                }
                for new in &added {
                    if consumed.contains(new) {
                        continue;
                    }
                    let m = self.meta(renamed_on_a, new).unwrap();
                    if m.size != base.side_size(renamed_on_a) {
                        continue;
                    }
                    let h = self.hash(renamed_on_a, new)?;
                    if h != base.side_hash(renamed_on_a) {
                        continue;
                    }
                    plan.moves.push(PlanItem {
                        path: format!("{old} -> {new}"),
                        side: if renamed_on_a { "b" } else { "a" }.into(),
                        size: m.size,
                        reason: "rename_detected".into(),
                    });
                    plan.ops.push(Op::Move { on_a: !renamed_on_a, from: old.clone(), to: new.clone() });
                    consumed.insert(old.clone());
                    consumed.insert(new.clone());
                    break;
                }
            }
        }
        Ok(consumed)
    }

    fn make_conflict(
        &self,
        rel: &str,
        reason: &str,
        a_hash: Option<String>,
        b_hash: Option<String>,
    ) -> PendingConflict {
        let a = self.meta(true, rel);
        let b = self.meta(false, rel);
        PendingConflict {
            id: super::new_opaque_id(),
            pair_id: self.pair.id.clone(),
            path: rel.to_string(),
            reason: reason.to_string(),
            a_size: a.map(|m| m.size),
            b_size: b.map(|m| m.size),
            a_mtime: a.map(|m| m.mtime),
            b_mtime: b.map(|m| m.mtime),
            a_hash,
            b_hash,
            detected_at: self.now,
        }
    }

    fn push_copy(&self, plan: &mut Plan, from_a: bool, rel: &str, kind: &'static str) {
        let size = self.meta(from_a, rel).map(|m| m.size).unwrap_or(0);
        let item = PlanItem {
            path: rel.to_string(),
            side: if from_a { "b" } else { "a" }.into(),
            size,
            reason: kind.into(),
        };
        if kind == "add" || kind == "restore" {
            plan.add.push(item);
        } else {
            plan.update.push(item);
        }
        plan.ops.push(Op::Copy { from_a, rel: rel.to_string(), dest_rel: rel.to_string(), kind, size });
    }

    fn push_skip(&self, plan: &mut Plan, rel: &str, reason: &str) {
        plan.skip.push(PlanItem { path: rel.to_string(), side: "both".into(), size: 0, reason: reason.into() });
        plan.ops.push(Op::Skip { rel: rel.to_string(), reason: reason.into() });
    }

    fn push_conflict(
        &mut self,
        plan: &mut Plan,
        rel: &str,
        reason: &str,
    ) -> Result<(), CloudError> {
        let a_hash = if self.meta(true, rel).is_some() { Some(self.hash(true, rel)?) } else { None };
        let b_hash = if self.meta(false, rel).is_some() { Some(self.hash(false, rel)?) } else { None };
        let conflict = self.make_conflict(rel, reason, a_hash, b_hash);
        plan.conflict.push(PlanItem {
            path: rel.to_string(),
            side: "both".into(),
            size: self.meta(true, rel).map(|m| m.size).unwrap_or(0),
            reason: reason.into(),
        });
        plan.ops.push(Op::Conflict { conflict });
        Ok(())
    }

    /// Baseline entry recording that both sides intentionally differ
    /// (keep_local/keep_remote winner already applied by copy, or a
    /// diverged state where the loser side keeps its version).
    fn diverged_entry(&mut self, rel: &str, state: &str) -> Result<ManifestEntry, CloudError> {
        let a = self.meta(true, rel);
        let b = self.meta(false, rel);
        let a_hash = if a.is_some() { Some(self.hash(true, rel)?) } else { None };
        let b_hash = if b.is_some() { Some(self.hash(false, rel)?) } else { None };
        let version = self.manifest.get(rel).map(|e| e.version + 1).unwrap_or(1);
        Ok(ManifestEntry {
            path: rel.to_string(),
            size: a.map(|m| m.size).unwrap_or_else(|| b.map(|m| m.size).unwrap_or(0)),
            mtime: a.map(|m| m.mtime).unwrap_or_else(|| b.map(|m| m.mtime).unwrap_or(0)),
            hash: a_hash.clone().or_else(|| b_hash.clone()).unwrap_or_else(|| "0".repeat(64)),
            state: state.into(),
            version,
            a_size: a.map(|m| m.size),
            b_size: b.map(|m| m.size),
            a_mtime: a.map(|m| m.mtime),
            b_mtime: b.map(|m| m.mtime),
            a_hash,
            b_hash,
        })
    }

    /// Both sides hold different content (or delete-vs-modify):
    /// apply the conflict policy. Never a silent overwrite.
    fn resolve_conflict(
        &mut self,
        plan: &mut Plan,
        rel: &str,
        reason: &str,
    ) -> Result<(), CloudError> {
        let a = self.meta(true, rel);
        let b = self.meta(false, rel);
        match self.pair.conflict_policy {
            ConflictPolicy::Ask => self.push_conflict(plan, rel, reason),
            ConflictPolicy::KeepLocal => {
                // A wins. If A deleted it, B is deleted too (explicit
                // policy choice; still gated by confirm_deletions).
                if a.is_some() {
                    self.push_copy(plan, true, rel, "update");
                } else if b.is_some() {
                    self.push_delete(plan, false, rel, "conflict_keep_local");
                }
                Ok(())
            }
            ConflictPolicy::KeepRemote => {
                if b.is_some() {
                    self.push_copy(plan, false, rel, "update");
                } else if a.is_some() {
                    self.push_delete(plan, true, rel, "conflict_keep_remote");
                }
                Ok(())
            }
            ConflictPolicy::KeepBoth => {
                if a.is_some() && b.is_some() {
                    let a_hash = self.hash(true, rel)?;
                    let b_hash = self.hash(false, rel)?;
                    let size = a.map(|m| m.size).unwrap_or(0);
                    plan.update.push(PlanItem {
                        path: rel.to_string(),
                        side: "b".into(),
                        size,
                        reason: "conflict_keep_both".into(),
                    });
                    plan.ops.push(Op::CopyConflictBoth { from_a: true, rel: rel.to_string(), size, a_hash, b_hash });
                } else if a.is_some() {
                    self.push_copy(plan, true, rel, "restore");
                } else if b.is_some() {
                    self.push_copy(plan, false, rel, "restore");
                }
                Ok(())
            }
            ConflictPolicy::Newest => {
                match (a, b) {
                    (Some(am), Some(bm)) if (am.mtime - bm.mtime).abs() > NEWEST_THRESHOLD_SECS => {
                        if am.mtime > bm.mtime {
                            self.push_copy(plan, true, rel, "update");
                        } else {
                            self.push_copy(plan, false, rel, "update");
                        }
                        Ok(())
                    }
                    // Delete-vs-modify has no deletion timestamp, and
                    // near-equal mtimes may be clock skew: ask.
                    _ => self.push_conflict(plan, rel, "newest_ambiguous"),
                }
            }
        }
    }

    fn push_delete(&self, plan: &mut Plan, on_a: bool, rel: &str, reason: &str) {
        let size = self.meta(on_a, rel).map(|m| m.size).unwrap_or(0);
        plan.delete.push(PlanItem {
            path: rel.to_string(),
            side: if on_a { "a" } else { "b" }.into(),
            size,
            reason: reason.into(),
        });
        plan.ops.push(Op::Delete { on_a, rel: rel.to_string() });
    }

    /// Deletion on `deleted_on_a` side, other side unchanged.
    fn deletion_decision(&mut self, plan: &mut Plan, rel: &str, deleted_on_a: bool) -> Result<(), CloudError> {
        match self.pair.deletion_policy {
            DeletionPolicy::Propagate => {
                self.push_delete(plan, !deleted_on_a, rel, "deletion_propagate");
                Ok(())
            }
            DeletionPolicy::Never => {
                // Keep the surviving file; record the suppressed
                // deletion so later runs skip quietly instead of
                // re-reporting (or restoring) forever.
                let entry = self.diverged_entry(rel, "delete_suppressed")?;
                plan.ops.push(Op::Adopt { entry });
                self.push_skip(plan, rel, "deletion_suppressed_never_policy");
                Ok(())
            }
        }
    }

    fn decide(&mut self, plan: &mut Plan, rel: &str) -> Result<(), CloudError> {
        use SideState::*;
        let a_state = self.side_state(true, rel)?;
        let b_state = self.side_state(false, rel)?;
        let dir = self.pair.direction;
        match (a_state, b_state) {
            (Absent, Absent) => Ok(()),
            (Unchanged, Unchanged) => {
                // Absorb possible mtime drift (hash already confirmed
                // equality when mtimes differed) into the baseline.
                if let Some(base) = self.manifest.get(rel) {
                    let a = self.meta(true, rel).unwrap();
                    let b = self.meta(false, rel).unwrap();
                    if base.side_mtime(true) != a.mtime || base.side_mtime(false) != b.mtime {
                        let mut entry = base.clone();
                        entry.a_mtime = Some(a.mtime);
                        entry.b_mtime = Some(b.mtime);
                        entry.mtime = a.mtime.max(b.mtime);
                        plan.ops.push(Op::Adopt { entry });
                    }
                }
                self.push_skip(plan, rel, "unchanged");
                Ok(())
            }
            (Deleted, Deleted) => {
                plan.ops.push(Op::RemoveManifest { rel: rel.to_string() });
                self.push_skip(plan, rel, "deleted_both");
                Ok(())
            }
            (Added, Absent) => {
                if dir.allows_a_to_b() {
                    self.push_copy(plan, true, rel, "add");
                } else {
                    self.push_skip(plan, rel, "direction");
                }
                Ok(())
            }
            (Absent, Added) => {
                if dir.allows_b_to_a() {
                    self.push_copy(plan, false, rel, "add");
                } else {
                    self.push_skip(plan, rel, "direction");
                }
                Ok(())
            }
            (Added, Added) => {
                let ah = self.hash(true, rel)?;
                let bh = self.hash(false, rel)?;
                if ah == bh {
                    let a = self.meta(true, rel).unwrap();
                    let b = self.meta(false, rel).unwrap();
                    plan.ops.push(Op::Adopt {
                        entry: ManifestEntry::synced(rel, a.size, a.mtime.max(b.mtime), ah, a.mtime, b.mtime),
                    });
                    self.push_skip(plan, rel, "identical_both_sides");
                    Ok(())
                } else {
                    self.resolve_conflict(plan, rel, "both_added")
                }
            }
            (Changed, Unchanged) => {
                if dir.allows_a_to_b() {
                    self.push_copy(plan, true, rel, "update");
                    Ok(())
                } else {
                    // Dest-side local edit in a one-way pair: copying
                    // B over it would silently destroy the edit.
                    self.resolve_conflict(plan, rel, "both_modified")
                }
            }
            (Unchanged, Changed) => {
                if dir.allows_b_to_a() {
                    self.push_copy(plan, false, rel, "update");
                    Ok(())
                } else {
                    self.resolve_conflict(plan, rel, "both_modified")
                }
            }
            (Changed, Changed) => {
                let ah = self.hash(true, rel)?;
                let bh = self.hash(false, rel)?;
                if ah == bh {
                    let a = self.meta(true, rel).unwrap();
                    let b = self.meta(false, rel).unwrap();
                    let mut entry =
                        ManifestEntry::synced(rel, a.size, a.mtime.max(b.mtime), ah, a.mtime, b.mtime);
                    entry.version = self.manifest.get(rel).map(|e| e.version + 1).unwrap_or(1);
                    plan.ops.push(Op::Adopt { entry });
                    self.push_skip(plan, rel, "identical_both_sides");
                    Ok(())
                } else {
                    self.resolve_conflict(plan, rel, "both_modified")
                }
            }
            (Deleted, Unchanged) => {
                if dir == Direction::TwoWay || dir.allows_a_to_b() {
                    // Deletion on the propagating side.
                    self.deletion_decision(plan, rel, true)
                } else {
                    // from_nodeva: A is the dest; B still has it -> restore.
                    self.push_copy(plan, false, rel, "restore");
                    Ok(())
                }
            }
            (Unchanged, Deleted) => {
                if dir == Direction::TwoWay || dir.allows_b_to_a() {
                    self.deletion_decision(plan, rel, false)
                } else {
                    self.push_copy(plan, true, rel, "restore");
                    Ok(())
                }
            }
            (Deleted, Changed) | (Changed, Deleted) => {
                self.resolve_conflict(plan, rel, "delete_vs_modify")
            }
            // Baseline exists on one side only is impossible (manifest
            // is shared), but Added-vs-Deleted etc. can arise after a
            // diverged baseline; treat as conflict, never guess.
            _ => self.resolve_conflict(plan, rel, "both_modified"),
        }
    }
}
