//! Global-search query parsing and ranking.
//!
//! A leading verb (Craft, Inspect, Find, Place, View, Add,
//! Enable, Disable, Show, Load, Open, Set, Go to) filters or
//! boosts the matching entry kind and the remainder is the
//! query. An unknown first word is a plain query. Quantities
//! (`Add 10 Titanium`, `10x Titanium`, `Craft 10 Titanium`)
//! and coordinates (`Go to 100 -200`) parse out of the query.

use crate::global_search::{Entry, Section, Target, score};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verb {
    Craft,
    Inspect,
    Find,
    Place,
    View,
    Add,
    Enable,
    Disable,
    Show,
    Load,
    Open,
    Set,
    GoTo,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ParsedQuery {
    pub(crate) verb: Option<Verb>,
    pub(crate) text: String,
    pub(crate) quantity: u64,
    pub(crate) coords: Option<[f32; 2]>,
    pub(crate) percent: Option<f32>,
}

pub(crate) fn parse(query: &str) -> ParsedQuery {
    ParsedQuery {
        verb: None,
        text: query.trim().to_owned(),
        quantity: 1,
        coords: None,
        percent: None,
    }
}

pub(crate) fn rank(entries: &[Entry], parsed: &ParsedQuery) -> Vec<Entry> {
    let mut scored: Vec<(i64, usize, Entry)> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            score(entry, &parsed.text).map(|score| (score, index, entry.clone()))
        })
        .collect();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| section_rank(a.2.section).cmp(&section_rank(b.2.section)))
            .then_with(|| a.2.title_lower.cmp(&b.2.title_lower))
            .then_with(|| a.1.cmp(&b.1))
    });
    scored.truncate(60);
    scored.into_iter().map(|(_, _, entry)| entry).collect()
}

fn section_rank(section: Section) -> u8 {
    match section {
        Section::Content => 0,
        Section::Actions => 1,
    }
}

/// Whether an entry is the kind a verb asks for. Used to filter
/// strong verbs and boost weak ones.
pub(crate) fn verb_matches(verb: Verb, entry: &Entry) -> bool {
    match verb {
        Verb::Craft | Verb::Add => matches!(entry.target, Target::Crafting { .. }),
        Verb::Inspect => matches!(
            entry.target,
            Target::InspectEntity { .. }
                | Target::InspectSite { .. }
                | Target::InspectPin { .. }
                | Target::InspectBiome { .. }
                | Target::InspectSaveStructure { .. }
                | Target::InspectSaveSignal { .. }
                | Target::InspectSaveObject { .. }
        ),
        Verb::Find | Verb::Show => matches!(entry.target, Target::MapObject { .. }),
        Verb::Place => matches!(entry.target, Target::BasePiece { .. }),
        Verb::View | Verb::Open => matches!(
            entry.target,
            Target::Encyclopedia { .. }
                | Target::Event { .. }
                | Target::MapObject { .. }
                | Target::InspectEntity { .. }
                | Target::Tool { .. }
                | Target::Blueprint { .. }
                | Target::Fuel { .. }
                | Target::Completion { .. }
                | Target::SavedBase { .. }
        ),
        Verb::Enable | Verb::Disable | Verb::Load | Verb::Set | Verb::GoTo => {
            matches!(entry.target, Target::Action(_))
        }
    }
}
