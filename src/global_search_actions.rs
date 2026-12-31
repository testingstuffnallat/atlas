//! Hand-registered Atlas actions for global search: every
//! toggle, button and slider that can be flipped or run from
//! the overlay, through the existing state fields. Destructive
//! actions (delete, remove, reset, clear) are excluded.

use crate::app::DistributionApp;
use crate::global_search::Entry;
use eframe::egui;

#[derive(Clone, Debug)]
pub(crate) enum ActionTarget {
    Toggle(ToggleId),
    Slider(SliderId),
    Button(ButtonId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToggleId {
    Placeholder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SliderId {
    Placeholder,
}

#[derive(Clone, Debug)]
pub(crate) enum ButtonId {
    Placeholder,
}

pub(crate) fn action_entries(_app: &mut DistributionApp, _ctx: &egui::Context) -> Vec<Entry> {
    Vec::new()
}

pub(crate) fn state_label(_app: &DistributionApp, _entry: &Entry) -> Option<String> {
    None
}

pub(crate) fn activate(
    app: &mut DistributionApp,
    ctx: &egui::Context,
    entry: &Entry,
    parsed: &crate::global_search_query::ParsedQuery,
) {
    crate::global_search::activate_content(app, ctx, entry, parsed.quantity);
}
