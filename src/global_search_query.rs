//! Global-search query parsing and ranking.
//!
//! A leading verb (Craft, Inspect, Find, Place, View, Add,
//! Enable, Disable, Show, Load, Open, Set, Go to) filters or
//! boosts the matching entry kind and the remainder is the
//! query. An unknown first word is a plain query. Quantities
//! (`Add 10 Titanium`, `10x Titanium`, `Craft 10 Titanium`),
//! slider percents (`Set Biome Shading to 50%`) and coordinates
//! (`Go to 100 -200`) parse out of the query.

use crate::global_search::{Entry, Section, Target, score};
use crate::global_search_actions::{ActionTarget, ButtonId};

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

#[derive(Clone, Debug)]
pub(crate) struct ParsedQuery {
    pub(crate) verb: Option<Verb>,
    pub(crate) text: String,
    pub(crate) quantity: u64,
    pub(crate) coords: Option<[f32; 2]>,
    pub(crate) percent: Option<f32>,
}

impl Default for ParsedQuery {
    fn default() -> Self {
        Self {
            verb: None,
            text: String::new(),
            quantity: 1,
            coords: None,
            percent: None,
        }
    }
}

const VERBS: &[(&str, Verb)] = &[
    ("craft", Verb::Craft),
    ("inspect", Verb::Inspect),
    ("find", Verb::Find),
    ("place", Verb::Place),
    ("view", Verb::View),
    ("add", Verb::Add),
    ("enable", Verb::Enable),
    ("disable", Verb::Disable),
    ("show", Verb::Show),
    ("load", Verb::Load),
    ("open", Verb::Open),
    ("set", Verb::Set),
];

pub(crate) fn parse(query: &str) -> ParsedQuery {
    let query = query.trim();
    let mut parsed = ParsedQuery::default();
    if query.is_empty() {
        return parsed;
    }
    // `10x Titanium` with no verb is a quantity add.
    if let Some((quantity, rest)) = split_quantity_prefix(query) {
        parsed.quantity = quantity;
        parsed.text = rest.to_owned();
        return parsed;
    }
    let lower = query.to_lowercase();
    // Two-word verb first.
    if let Some(rest) = strip_verb(&lower, query, "go to") {
        parsed.verb = Some(Verb::GoTo);
        parsed.coords = parse_coords(rest);
        parsed.text = if parsed.coords.is_some() {
            String::new()
        } else {
            rest.to_owned()
        };
        return parsed;
    }
    for (word, verb) in VERBS {
        if let Some(rest) = strip_verb(&lower, query, word) {
            parsed.verb = Some(*verb);
            let mut rest = rest.trim();
            match verb {
                Verb::Craft | Verb::Add | Verb::Place => {
                    if let Some((quantity, tail)) = split_quantity(rest) {
                        parsed.quantity = quantity;
                        rest = tail;
                    }
                }
                Verb::Set => {
                    if let Some((percent, tail)) = split_percent(rest) {
                        parsed.percent = Some(percent);
                        parsed.text = tail;
                        return parsed;
                    }
                }
                _ => {}
            }
            parsed.text = rest.to_owned();
            return parsed;
        }
    }
    parsed.text = query.to_owned();
    parsed
}

/// The remainder after `verb` when the query starts with it as a
/// whole word, preserving the remainder's original case.
fn strip_verb<'a>(lower: &str, query: &'a str, verb: &str) -> Option<&'a str> {
    let rest_lower = lower.strip_prefix(verb)?;
    if rest_lower.is_empty() {
        return Some("");
    }
    if !rest_lower.starts_with(char::is_whitespace) {
        return None;
    }
    Some(query[verb.len()..].trim_start())
}

/// `10x Titanium` / `10 x Titanium` at the start.
fn split_quantity_prefix(query: &str) -> Option<(u64, &str)> {
    let digits: usize = query.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let (number, rest) = query.split_at(digits);
    let rest = rest.trim_start();
    let rest = rest.strip_prefix(['x', 'X'])?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let quantity: u64 = number.parse().ok()?;
    (quantity > 0).then_some((quantity.min(9999), rest.trim()))
}

/// `10 Titanium` / `10x Titanium` after a verb.
fn split_quantity(rest: &str) -> Option<(u64, &str)> {
    if let Some(found) = split_quantity_prefix(rest) {
        return Some(found);
    }
    let digits: usize = rest.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let (number, tail) = rest.split_at(digits);
    if !tail.starts_with(char::is_whitespace) {
        return None;
    }
    let quantity: u64 = number.parse().ok()?;
    (quantity > 0).then_some((quantity.min(9999), tail.trim()))
}

/// `Biome Shading to 50%`, `Biome Shading 50%` or `50% Biome
/// Shading`: the percent and the remaining slider name.
fn split_percent(rest: &str) -> Option<(f32, String)> {
    for (index, _) in rest.match_indices('%') {
        let before = &rest[..index];
        let digits_start = before
            .rfind(|c: char| !(c.is_ascii_digit() || c == '.'))
            .map_or(0, |position| position + 1);
        let Ok(percent) = before[digits_start..].parse::<f32>() else {
            continue;
        };
        if !(0.0..=100.0).contains(&percent) {
            continue;
        }
        let mut name = format!("{} {}", &rest[..digits_start], &rest[index + 1..]);
        name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(stripped) = name
            .to_lowercase()
            .strip_suffix(" to")
            .map(|_| name[..name.len() - 3].trim_end().to_owned())
        {
            name = stripped;
        }
        if let Some(stripped) = name
            .to_lowercase()
            .strip_prefix("to ")
            .map(|_| name[3..].trim_start().to_owned())
        {
            name = stripped;
        }
        return Some((percent, name));
    }
    None
}

/// `100 -200`, `100, -200`, `x=100 z=-200`.
fn parse_coords(rest: &str) -> Option<[f32; 2]> {
    let mut x = None;
    let mut z = None;
    let mut plain = Vec::new();
    for token in rest.split(|c: char| c.is_whitespace() || c == ',') {
        if token.is_empty() {
            continue;
        }
        let lower = token.to_lowercase();
        if let Some(value) = lower.strip_prefix("x=") {
            x = value.parse().ok();
        } else if let Some(value) = lower.strip_prefix("z=") {
            z = value.parse().ok();
        } else {
            plain.push(token.parse::<f32>().ok()?);
        }
    }
    match (x, z, plain.as_slice()) {
        (Some(x), Some(z), []) => Some([x, z]),
        (None, None, [x, z]) => Some([*x, *z]),
        _ => None,
    }
}

pub(crate) fn rank(entries: &[Entry], parsed: &ParsedQuery) -> Vec<Entry> {
    let mut scored: Vec<(i64, usize, Entry)> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            if let Some(verb) = parsed.verb
                && verb_filters(verb)
                && !verb_matches(verb, entry)
            {
                return None;
            }
            let mut value = score(entry, &parsed.text)?;
            if let Some(verb) = parsed.verb
                && verb_matches(verb, entry)
            {
                value += 1000;
            }
            Some((value, index, entry.clone()))
        })
        .collect();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| section_rank(a.2.section).cmp(&section_rank(b.2.section)))
            .then_with(|| a.2.title_lower.cmp(&b.2.title_lower))
            .then_with(|| a.1.cmp(&b.1))
    });
    // No result cap: every match stays reachable. The overlay
    // virtualises rendering and caches this ranking per query,
    // so the full list costs nothing per frame.
    scored.into_iter().map(|(_, _, entry)| entry).collect()
}

fn section_rank(section: Section) -> u8 {
    match section {
        Section::Content => 0,
        Section::Actions => 1,
    }
}

/// Strong verbs filter to their entry kind; Show and Open boost
/// theirs and keep everything else reachable.
fn verb_filters(verb: Verb) -> bool {
    !matches!(verb, Verb::Show | Verb::Open)
}

/// Whether an entry is the kind a verb asks for.
pub(crate) fn verb_matches(verb: Verb, entry: &Entry) -> bool {
    match verb {
        Verb::Craft => matches!(entry.target, Target::Crafting { .. }),
        Verb::Add => matches!(
            entry.target,
            Target::Crafting { .. } | Target::BasePiece { .. }
        ),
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
        Verb::Find => matches!(entry.target, Target::MapObject { .. }),
        Verb::Show => {
            matches!(
                entry.target,
                Target::MapObject { .. }
                    | Target::Tool { .. }
                    | Target::Blueprint { .. }
                    | Target::Fuel { .. }
                    | Target::Encyclopedia { .. }
                    | Target::Event { .. }
            ) || matches!(&entry.target, Target::Action(ActionTarget::Toggle(_)))
                && entry.title_lower.starts_with("enable ")
        }
        Verb::Place => {
            matches!(entry.target, Target::BasePiece { .. })
                || matches!(
                    &entry.target,
                    Target::Action(ActionTarget::Button(ButtonId::PlaceScanner))
                )
        }
        Verb::View => matches!(
            entry.target,
            Target::Encyclopedia { .. }
                | Target::Event { .. }
                | Target::MapObject { .. }
                | Target::InspectEntity { .. }
                | Target::InspectSite { .. }
                | Target::Tool { .. }
                | Target::Blueprint { .. }
                | Target::Fuel { .. }
                | Target::Completion { .. }
                | Target::SavedBase { .. }
        ),
        Verb::Enable => {
            matches!(&entry.target, Target::Action(ActionTarget::Toggle(_)))
                && entry.title_lower.starts_with("enable ")
        }
        Verb::Disable => {
            matches!(&entry.target, Target::Action(ActionTarget::Toggle(_)))
                && entry.title_lower.starts_with("disable ")
        }
        Verb::Load => {
            matches!(
                &entry.target,
                Target::Action(ActionTarget::Button(ButtonId::LoadSave { .. }))
            ) || matches!(entry.target, Target::SavedBase { .. })
        }
        Verb::Open => {
            matches!(
                &entry.target,
                Target::Action(ActionTarget::Button(
                    ButtonId::OpenScreen(_)
                        | ButtonId::OpenTool(_)
                        | ButtonId::OpenSettingsSection(_)
                        | ButtonId::OpenWebMap
                        | ButtonId::OpenLogFolder
                ))
            ) || matches!(
                entry.target,
                Target::Tool { .. }
                    | Target::Encyclopedia { .. }
                    | Target::Event { .. }
                    | Target::Blueprint { .. }
                    | Target::Fuel { .. }
            )
        }
        Verb::Set => {
            matches!(&entry.target, Target::Action(ActionTarget::Slider(_)))
                || entry.title_lower.starts_with("set ")
        }
        Verb::GoTo => matches!(
            entry.target,
            Target::MapObject { .. }
                | Target::InspectEntity { .. }
                | Target::InspectPin { .. }
                | Target::InspectSaveStructure { .. }
                | Target::InspectSaveSignal { .. }
                | Target::InspectSaveObject { .. }
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbs_parse_with_remainder() {
        let parsed = parse("Craft Titanium");
        assert_eq!(parsed.verb, Some(Verb::Craft));
        assert_eq!(parsed.text, "Titanium");
        assert_eq!(parsed.quantity, 1);
        let parsed = parse("inspect Nuclear Reactor Fragment");
        assert_eq!(parsed.verb, Some(Verb::Inspect));
        assert_eq!(parsed.text, "Nuclear Reactor Fragment");
        let parsed = parse("Enable Current Layer Only");
        assert_eq!(parsed.verb, Some(Verb::Enable));
        assert_eq!(parsed.text, "Current Layer Only");
    }

    #[test]
    fn unknown_verb_is_plain_query() {
        let parsed = parse("Titanium Ingot");
        assert_eq!(parsed.verb, None);
        assert_eq!(parsed.text, "Titanium Ingot");
        // A verb as part of a longer word is not a verb.
        let parsed = parse("Settings");
        assert_eq!(parsed.verb, None);
        assert_eq!(parsed.text, "Settings");
    }

    #[test]
    fn quantities_parse() {
        for query in ["Add 10 Titanium", "Craft 10 Titanium", "10x Titanium"] {
            let parsed = parse(query);
            assert_eq!(parsed.quantity, 10, "{query}");
            assert_eq!(parsed.text, "Titanium", "{query}");
        }
        let parsed = parse("Add Titanium");
        assert_eq!(parsed.quantity, 1);
        assert_eq!(parsed.text, "Titanium");
    }

    #[test]
    fn set_percent_parses() {
        let parsed = parse("Set Biome Shading to 50%");
        assert_eq!(parsed.verb, Some(Verb::Set));
        assert_eq!(parsed.percent, Some(50.0));
        assert_eq!(parsed.text, "Biome Shading");
        let parsed = parse("Set Text Size");
        assert_eq!(parsed.percent, None);
        assert_eq!(parsed.text, "Text Size");
    }

    #[test]
    fn go_to_coords_parse() {
        for query in ["Go to 100 -200", "Go to 100, -200", "go to x=100 z=-200"] {
            let parsed = parse(query);
            assert_eq!(parsed.verb, Some(Verb::GoTo), "{query}");
            assert_eq!(parsed.coords, Some([100.0, -200.0]), "{query}");
        }
        let parsed = parse("Go to Lifepod");
        assert_eq!(parsed.coords, None);
        assert_eq!(parsed.text, "Lifepod");
    }

    fn entry(title: &str, target: Target) -> Entry {
        Entry::new(
            title.into(),
            "Map".into(),
            Section::Content,
            None,
            false,
            "",
            target,
        )
    }

    #[test]
    fn verb_filters_to_its_kind() {
        let entries = vec![
            entry(
                "Titanium",
                Target::Crafting {
                    id: "titanium".into(),
                },
            ),
            entry(
                "Titanium",
                Target::MapObject {
                    ids: vec![1],
                    name: "Titanium".into(),
                },
            ),
        ];
        let ranked = rank(&entries, &parse("Craft Titanium"));
        assert_eq!(ranked.len(), 1);
        assert!(matches!(ranked[0].target, Target::Crafting { .. }));
        let ranked = rank(&entries, &parse("Find Titanium"));
        assert_eq!(ranked.len(), 1);
        assert!(matches!(ranked[0].target, Target::MapObject { .. }));
        // Plain query keeps both destinations.
        assert_eq!(rank(&entries, &parse("Titanium")).len(), 2);
    }

    #[test]
    fn rank_returns_every_match_uncapped() {
        // No list caps: more matches than the old 60-result
        // limit all stay reachable, best first.
        let entries: Vec<Entry> = (0..150)
            .map(|index| {
                entry(
                    &format!("Titanium {index}"),
                    Target::Crafting {
                        id: format!("titanium-{index}"),
                    },
                )
            })
            .collect();
        assert_eq!(rank(&entries, &parse("Titanium")).len(), 150);
        assert_eq!(rank(&entries, &parse("")).len(), 150);
    }

    #[test]
    fn enable_only_matches_off_toggles() {
        let entries = vec![
            entry(
                "Enable Current Layer Only",
                Target::Action(ActionTarget::Toggle(
                    crate::global_search_actions::ToggleId::CurrentLayerOnly,
                )),
            ),
            entry(
                "Disable Show Compass",
                Target::Action(ActionTarget::Toggle(
                    crate::global_search_actions::ToggleId::ShowCompass,
                )),
            ),
        ];
        let ranked = rank(&entries, &parse("Enable Current Layer Only"));
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].title, "Enable Current Layer Only");
        let ranked = rank(&entries, &parse("Disable Show Compass"));
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].title, "Disable Show Compass");
    }
}
