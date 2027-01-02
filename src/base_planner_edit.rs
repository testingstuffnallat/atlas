//! Bounded whole-plan undo and portable clipboard records. No models or game
//! data enter the clipboard; paste remaps IDs and validates interior sockets.
use super::{Plan, Planner, rules};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, VecDeque};

const HISTORY_LIMIT: usize = 100;
const MAX_CLIPBOARD_BYTES: usize = 64 * 1024 * 1024;
#[derive(Default)]
pub(super) struct History {
    undo: VecDeque<Plan>,
    redo: VecDeque<Plan>,
    clipboard: Option<String>,
}
#[derive(Serialize, Deserialize)]
struct Clipboard {
    format: String,
    version: u32,
    plan: Plan,
    interiors: Vec<rules::Attachment>,
    #[serde(default)]
    free_placements: Vec<rules::FreePlacement>,
}
/// Selection and focus are not edits; changing them must not wipe redo history.
fn content_changed(a: &Plan, b: &Plan) -> bool {
    a.placements != b.placements
        || a.attachments != b.attachments
        || a.free_placements != b.free_placements
        || a.disabled_partitions != b.disabled_partitions
        || a.base_names != b.base_names
        || a.depth != b.depth
        || a.daylight != b.daylight
        || a.gathered != b.gathered
}
fn text_editing(ctx: &egui::Context) -> bool {
    ctx.memory(|m| m.focused())
        .and_then(|id| egui::TextEdit::load_state(ctx, id))
        .is_some()
}
impl Planner {
    pub(super) fn record_edit(&mut self, before: Plan) {
        if content_changed(&before, &self.plan) {
            self.history.undo.push_back(before);
            if self.history.undo.len() > HISTORY_LIMIT {
                self.history.undo.pop_front();
            }
            self.history.redo.clear();
            // Autosave the working plan (debounced) so closing
            // or crashing never loses it; Saved Bases are a
            // separate explicit save.
            self.workspace_pending = true;
            self.flush_workspace_if_due();
        }
    }
    fn restore_history(&mut self, plan: Plan) {
        self.plan = plan;
        self.selected_piece = None;
        self.selected = None;
        self.selected_ids.clear();
        self.renaming_base = None;
        self.inspect = true;
        // IDs remain monotonic across undo/redo to avoid reviving stale handles.
        let max = self
            .plan
            .placements
            .iter()
            .map(|p| p.id)
            .chain(
                self.plan
                    .attachments
                    .iter()
                    .chain(&self.plan.disabled_partitions)
                    .map(|a| a.id),
            )
            .chain(self.plan.placements.iter().map(|p| p.base_id))
            .chain(
                self.plan
                    .free_placements
                    .iter()
                    .flat_map(|item| [item.id, item.base_id]),
            )
            .max()
            .unwrap_or(0);
        self.next_id = self.next_id.max(max.saturating_add(1));
        self.dirty = true;
    }
    pub(super) fn automation_history(&mut self, redo: bool) -> Result<(), String> {
        let plan = if redo {
            self.history.redo.pop_back().ok_or("Nothing to redo")?
        } else {
            self.history.undo.pop_back().ok_or("Nothing to undo")?
        };
        let before = self.plan.clone();
        let next_id = self.next_id;
        self.restore_history(plan);
        if let Err(error) = self.checkpoint_workspace() {
            let restore = self.plan.clone();
            if redo {
                self.history.redo.push_back(restore)
            } else {
                self.history.undo.push_back(restore)
            }
            self.restore_history(before);
            self.next_id = next_id;
            return Err(format!(
                "History edit was not applied because its checkpoint failed: {error}"
            ));
        }
        if redo {
            self.history.undo.push_back(before)
        } else {
            self.history.redo.push_back(before)
        }
        Ok(())
    }
    pub(super) fn history_shortcuts(&mut self, ctx: &egui::Context) {
        if text_editing(ctx) {
            return;
        }
        // egui's command modifier is Cmd on macOS and Ctrl on Windows/Linux.
        let redo = ctx.input_mut(|i| {
            i.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::Z,
            ) || i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y)
        });
        let undo =
            !redo && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z));
        if redo {
            if let Some(plan) = self.history.redo.pop_back() {
                self.history.undo.push_back(self.plan.clone());
                self.restore_history(plan);
            }
        } else if undo && let Some(plan) = self.history.undo.pop_back() {
            self.history.redo.push_back(self.plan.clone());
            self.restore_history(plan);
        }
    }
    fn copy_components(&mut self, ctx: &egui::Context, cut: bool) {
        if self.selected_ids.is_empty() {
            return;
        }
        let members: Vec<_> = self
            .plan
            .placements
            .iter()
            .filter(|p| self.selected_ids.contains(&p.id))
            .map(|p| p.id)
            .collect();
        let copied: BTreeSet<_> = members.iter().copied().collect();
        let interiors = self
            .plan
            .attachments
            .iter()
            .filter(|a| self.selected_ids.contains(&a.id) && !copied.contains(&a.parent_id))
            .cloned()
            .collect();
        let snapshot = self.snapshot(Some(&members));
        let snapshot_free: BTreeSet<_> = snapshot
            .free_placements
            .iter()
            .map(|item| item.id)
            .collect();
        let free_placements = self
            .plan
            .free_placements
            .iter()
            .filter(|item| {
                self.selected_ids.contains(&item.id) && !snapshot_free.contains(&item.id)
            })
            .cloned()
            .collect();
        let record = Clipboard {
            format: "atlas-base-components".into(),
            version: 1,
            plan: snapshot,
            interiors,
            free_placements,
        };
        match serde_json::to_string(&record) {
            Ok(text) => {
                ctx.copy_text(text.clone());
                self.history.clipboard = Some(text);
                if cut {
                    if self.remove_selected() {
                        self.message.clear();
                    }
                } else {
                    self.message.clear();
                }
            }
            Err(error) => self.message.set(format!("Cannot copy components: {error}")),
        }
    }
    fn paste_components(&mut self, text: &str) -> Result<(), String> {
        if text.len() > MAX_CLIPBOARD_BYTES {
            return Err("Copied components exceed the size limit.".into());
        }
        let record: Clipboard = serde_json::from_str(text)
            .map_err(|_| "The clipboard does not contain Atlas base components.")?;
        if record.format != "atlas-base-components" || record.version != 1 {
            return Err("Unsupported copied components.".into());
        }
        let target = self.selected;
        let selection_before = self.selected_ids.clone();
        let before = self.plan.clone();
        // Apply as one transaction: a rejected interior paste leaves no partial base.
        let result = (|| {
            let mut incoming = record.plan;
            incoming.free_placements.extend(record.free_placements);
            if !incoming.placements.is_empty() || !incoming.free_placements.is_empty() {
                self.apply_saved_plan(incoming, false)?;
                let old: BTreeSet<_> = before
                    .placements
                    .iter()
                    .map(|p| p.id)
                    .chain(before.attachments.iter().map(|a| a.id))
                    .chain(before.free_placements.iter().map(|item| item.id))
                    .collect();
                self.selected_ids = self
                    .plan
                    .placements
                    .iter()
                    .map(|p| p.id)
                    .chain(self.plan.attachments.iter().map(|a| a.id))
                    .chain(self.plan.free_placements.iter().map(|item| item.id))
                    .filter(|id| !old.contains(id))
                    .collect();
                self.selected = self
                    .plan
                    .placements
                    .iter()
                    .find(|p| self.selected_ids.contains(&p.id))
                    .map(|p| p.id);
            }
            if !record.interiors.is_empty() {
                let parent_id =
                    target.ok_or("Select a room before pasting interior components.")?;
                let parent = self
                    .plan
                    .placements
                    .iter()
                    .find(|p| p.id == parent_id)
                    .ok_or("Select a room before pasting interior components.")?
                    .clone();
                let owner = rules::find_piece(&self.data.pieces, &parent.tech)
                    .ok_or("The selected room has no imported data.")?;
                let mut selected = BTreeSet::new();
                for mut item in record.interiors {
                    let piece =
                        rules::find_piece(&self.data.pieces, &item.tech).ok_or_else(|| {
                            format!("Import data for {} before pasting it.", item.tech)
                        })?;
                    let slots = rules::slot_count(owner, piece).max(1);
                    let preferred = item.wall_slot.unwrap_or(0);
                    let slot = std::iter::once(preferred)
                        .chain(0..slots)
                        .filter(|s| *s < slots)
                        .find(|slot| {
                            rules::interior_allowed(
                                &self.data.pieces,
                                &self.plan.placements,
                                &self.plan.attachments,
                                parent_id,
                                piece,
                                Some(*slot),
                            )
                            .is_ok()
                        })
                        .ok_or_else(|| {
                            format!("No valid space for {} in the selected room.", piece.name)
                        })?;
                    item.id = self.next_id;
                    self.next_id = self.next_id.checked_add(1).ok_or("Too many components.")?;
                    item.parent_id = parent_id;
                    item.wall_slot = Some(slot);
                    if crate::base_planner_energy::is_charger(&item.tech) {
                        item.charging = true;
                    }
                    selected.insert(item.id);
                    self.plan.attachments.push(item);
                }
                self.selected = Some(parent_id);
                self.selected_ids = selected;
            }
            self.dirty = true;
            Ok(())
        })();
        if result.is_err() {
            self.plan = before;
            self.selected = target;
            self.selected_ids = selection_before;
        }
        result
    }
    pub(super) fn clipboard_shortcuts(&mut self, ctx: &egui::Context) {
        // Native paste/copy events are also emitted by platform menus. Consume
        // them only outside text fields, which retain normal text editing.
        let (copy, cut, paste) = ctx.input_mut(|i| {
            let mut copy = false;
            let mut cut = false;
            let mut paste = None;
            i.events.retain(|event| match event {
                egui::Event::Copy => {
                    copy = true;
                    false
                }
                egui::Event::Cut => {
                    cut = true;
                    false
                }
                egui::Event::Paste(text) => {
                    paste = Some(text.clone());
                    false
                }
                _ => true,
            });
            copy |= i.consume_key(egui::Modifiers::COMMAND, egui::Key::C);
            cut |= i.consume_key(egui::Modifiers::COMMAND, egui::Key::X);
            if i.consume_key(egui::Modifiers::COMMAND, egui::Key::V) && paste.is_none() {
                paste = self.history.clipboard.clone();
            }
            (copy, cut, paste)
        });
        if cut || copy {
            self.copy_components(ctx, cut);
        }
        if let Some(text) = paste {
            match self.paste_components(&text) {
                Ok(()) => self.message.clear(),
                Err(error) => self.message.set(error),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rules::Placement;

    fn placement(id: u64) -> Placement {
        Placement {
            id,
            tech: "BaseRoom".into(),
            ..Default::default()
        }
    }

    #[test]
    fn content_changed_ignores_identical_plans_and_detects_each_field() {
        let base = Plan::default();
        assert!(!content_changed(&base, &base.clone()));

        let mut changed = base.clone();
        changed.placements.push(placement(1));
        assert!(content_changed(&base, &changed));

        let mut changed = base.clone();
        changed.depth = 100.0;
        assert!(content_changed(&base, &changed));

        let mut changed = base.clone();
        changed.daylight = 0.5;
        assert!(content_changed(&base, &changed));

        let mut changed = base.clone();
        changed.base_names.insert(1, "Home".into());
        assert!(content_changed(&base, &changed));

        let mut changed = base.clone();
        changed.gathered.insert("Titanium".into());
        assert!(content_changed(&base, &changed));
    }

    #[test]
    fn history_defaults_empty_and_bounds_are_named() {
        let history = History::default();
        assert!(history.undo.is_empty());
        assert!(history.redo.is_empty());
        assert!(history.clipboard.is_none());
        assert_eq!(HISTORY_LIMIT, 100);
    }
}
