//! Resolve display names and optional TechType identifiers from imported metadata.
use atlas_core::Entity;
use std::{
    collections::BTreeMap,
    sync::{
        RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

/// Debug presentation mode: prefer TechType/internal names and numeric
/// IDs over display titles wherever a surface has that identity. This is
/// display-only; selection, sorting and persisted identities do not change.
static PREFER_IDS: AtomicBool = AtomicBool::new(false);
/// Numeric TechType IDs learned from imported entity/planning data, keyed
/// by (game index, TechType/internal name) so switching games in-process
/// cannot leak the other game's IDs onto a same-named TechType. Surfaces
/// that only carry a TechType string use this to show
/// `InternalName [123]` without each screen loading the same tables.
static TECH_IDS: RwLock<BTreeMap<(usize, String), u64>> = RwLock::new(BTreeMap::new());

pub fn set_prefer_ids(enabled: bool) {
    PREFER_IDS.store(enabled, Ordering::Relaxed);
}
pub fn prefer_ids() -> bool {
    PREFER_IDS.load(Ordering::Relaxed)
}
pub fn register_tech_ids<'a>(ids: impl IntoIterator<Item = (&'a str, u64)>) {
    let game = crate::game_profile::active().index();
    if let Ok(mut known) = TECH_IDS.write() {
        for (tech, id) in ids {
            if !tech.trim().is_empty() {
                known.insert((game, tech.to_owned()), id);
            }
        }
    }
}
pub fn tech_id(tech: &str) -> Option<u64> {
    let game = crate::game_profile::active().index();
    TECH_IDS.read().ok()?.get(&(game, tech.to_owned())).copied()
}
/// Format one entry label. With Prefer IDs on: internal name plus
/// bracketed numeric ID when both exist (`InternalName [123]`), the
/// internal name alone, `[123]` alone, or the title only as fallback.
/// An already-bracketed ID is never duplicated.
pub fn preferred_label_with(
    enabled: bool,
    title: &str,
    internal_name: Option<&str>,
    numeric_id: Option<u64>,
) -> String {
    if !enabled {
        return title.to_owned();
    }
    let internal = internal_name.map(str::trim).filter(|name| !name.is_empty());
    match (internal, numeric_id) {
        (Some(name), Some(id)) => {
            let bracket = format!("[{id}]");
            if name.ends_with(&bracket) {
                name.to_owned()
            } else {
                format!("{name} {bracket}")
            }
        }
        (Some(name), None) => name.to_owned(),
        (None, Some(id)) => format!("[{id}]"),
        (None, None) => title.to_owned(),
    }
}
pub fn preferred_label(
    title: &str,
    internal_name: Option<&str>,
    numeric_id: Option<u64>,
) -> String {
    preferred_label_with(prefer_ids(), title, internal_name, numeric_id)
}
/// Label for a TechType-carrying entry, resolving its numeric ID from
/// imported tables when one has been registered.
pub fn tech_label(title: &str, tech: &str) -> String {
    preferred_label(title, Some(tech), tech_id(tech))
}
/// Label where the internal identity is a plain string ID/name (event,
/// encyclopedia, site, section and similar keys).
pub fn id_label(title: &str, internal_id: &str) -> String {
    preferred_label(title, Some(internal_id), None)
}
#[derive(serde::Deserialize)]
pub struct Identifier {
    pub tech_name: Option<String>,
    pub tech_id: Option<u32>,
}
/// App-wide presentation preferences; game data and identifiers remain intact.
#[derive(Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct DisplayOptions {
    pub tech_name: bool,
    pub tech_id: bool,
    pub prefab_info: bool,
    pub file_paths: bool,
    /// Mirrored from Settings → Debug each frame; persisted there, not
    /// in the Object Information display preferences.
    #[serde(skip)]
    pub prefer_ids: bool,
}
impl DisplayOptions {
    pub fn allows_field(self, label: &str, value: &str) -> bool {
        let label = label.to_ascii_lowercase();
        let path = label.contains("path")
            || value.ends_with(".prefab")
            || value.starts_with("Assets/")
            || value.contains("WorldEntities/");
        if path {
            return self.file_paths;
        }
        if label.contains("prefab") || label.contains("class id") || label.contains("classid") {
            return self.prefab_info;
        }
        true
    }
    pub fn apply(self, names: &mut Names) {
        names.show_techtype = self.tech_name || self.prefer_ids;
        names.show_techtype_id = self.tech_id || self.prefer_ids;
        names.show_prefab = self.prefab_info;
        names.show_paths = self.file_paths;
    }
}
pub struct Names {
    pub show_techtype: bool,
    pub show_techtype_id: bool,
    pub show_prefab: bool,
    pub show_paths: bool,
    pub entries: BTreeMap<String, Identifier>,
}
impl Names {
    pub fn load() -> Self {
        let entries: BTreeMap<String, Identifier> =
            serde_json::from_str(atlas_core::assets::text("entity-identifiers.json"))
                .expect("Game TechType identifiers");
        register_tech_ids(
            entries
                .values()
                .filter_map(|entry| Some((entry.tech_name.as_deref()?, u64::from(entry.tech_id?)))),
        );
        Self {
            show_techtype: false,
            show_techtype_id: false,
            show_prefab: false,
            show_paths: false,
            entries,
        }
    }
    pub fn tech_name<'a>(&'a self, entity: &Entity) -> Option<&'a str> {
        self.entries.get(&entity.id)?.tech_name.as_deref()
    }
    pub fn internal(&self, entity: &Entity) -> String {
        if let Some(Identifier {
            tech_name: Some(name),
            tech_id: Some(id),
        }) = self.entries.get(&entity.id)
        {
            format!("{name} [{id}]")
        } else {
            let prefab = entity
                .prefab
                .rsplit('/')
                .next()
                .unwrap_or(&entity.prefab)
                .trim_end_matches(".prefab");
            format!("{prefab} [Prefab ID: {}]", entity.id)
        }
    }
    /// Prefer IDs label regardless of the current toggle, for payloads
    /// (web map) that carry both labels and switch client-side.
    pub fn preferred_label(&self, entity: &Entity) -> String {
        let numeric = self
            .entries
            .get(&entity.id)
            .and_then(|i| i.tech_id)
            .map(u64::from);
        let prefab = entity
            .prefab
            .rsplit('/')
            .next()
            .unwrap_or(&entity.prefab)
            .trim_end_matches(".prefab");
        let internal = self
            .tech_name(entity)
            .filter(|name| !name.trim().is_empty())
            .or_else(|| (!entity.tech.trim().is_empty()).then_some(entity.tech.as_str()))
            .or_else(|| (!prefab.trim().is_empty()).then_some(prefab));
        preferred_label_with(true, atlas_core::display_name(entity), internal, numeric)
    }
    // Use the same naming mode for map inspectors, lists, and saved-object indexes.
    pub fn label(&self, entity: &Entity) -> String {
        let numeric = self
            .entries
            .get(&entity.id)
            .and_then(|i| i.tech_id)
            .map(u64::from);
        if prefer_ids() {
            return self.preferred_label(entity);
        }
        let mut label = if self.show_techtype {
            self.tech_name(entity)
                .unwrap_or_else(|| atlas_core::display_name(entity))
                .to_owned()
        } else {
            atlas_core::display_name(entity).to_owned()
        };
        if self.show_techtype_id
            && let Some(id) = numeric
        {
            label.push_str(&format!(" [{id}]"));
        }
        label
    }
    pub fn row(
        &self,
        regular: &str,
        entities: impl Iterator<Item = impl std::borrow::Borrow<Entity>>,
    ) -> String {
        if !prefer_ids() && !self.show_techtype && !self.show_techtype_id {
            // Imported names separate variants with a middle dot;
            // display uses a comma like every other list.
            return regular.replace(" · Variant ", ", Variant ");
        }
        let names: std::collections::BTreeSet<_> =
            entities.map(|e| self.label(e.borrow())).collect();
        let mut name = names.into_iter().collect::<Vec<_>>().join(" / ");
        if let Some((_, variant)) = regular.split_once(" · Variant ") {
            name.push_str(&format!(", Variant {variant}"));
        }
        name
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn name_toggle_retains_ids_and_distinct_variants_without_inventing_techtypes() {
        let mut names = Names {
            show_techtype: false,
            show_techtype_id: false,
            show_prefab: false,
            show_paths: false,
            entries: BTreeMap::from([(
                "one".into(),
                Identifier {
                    tech_name: Some("PrecursorIonCrystal".into()),
                    tech_id: Some(42),
                },
            )]),
        };
        let e = Entity {
            id: "one".into(),
            name: "Ion cube".into(),
            tech: "PrecursorIonCrystal".into(),
            prefab: "Ion.prefab".into(),
        };
        assert_eq!(names.label(&e), "Ion cube");
        names.show_techtype = true;
        assert_eq!(names.label(&e), "PrecursorIonCrystal");
        names.show_techtype_id = true;
        assert_eq!(names.label(&e), "PrecursorIonCrystal [42]");
        assert_eq!(
            names.row("Ion cube · Variant 2", std::iter::once(&e)),
            "PrecursorIonCrystal [42], Variant 2"
        );
        names.show_techtype = false;
        assert_eq!(names.label(&e), "Ion cube [42]");
        names.show_techtype_id = false;
        assert_eq!(names.label(&e), "Ion cube");
        DisplayOptions {
            tech_name: false,
            tech_id: false,
            prefab_info: true,
            file_paths: true,
            prefer_ids: false,
        }
        .apply(&mut names);
        assert!(names.show_prefab && names.show_paths);
        assert_eq!(names.label(&e), "Ion cube");
        let paths_only = DisplayOptions {
            file_paths: true,
            ..Default::default()
        };
        assert!(paths_only.allows_field("Prefab path", "WorldEntities/Fish.prefab"));
        assert!(!paths_only.allows_field("Prefab ID", "abc"));
        assert!(DisplayOptions::default().allows_field("Health", "80"));
        let unknown = Entity {
            id: "other".into(),
            name: "Unknown".into(),
            tech: "".into(),
            prefab: "World/ControlRoom.prefab".into(),
        };
        assert_eq!(names.label(&unknown), "Unknown");
    }
    #[test]
    fn prefer_ids_format_covers_name_id_and_fallbacks() {
        assert_eq!(
            preferred_label_with(false, "Ion cube", Some("PrecursorIonCrystal"), Some(42)),
            "Ion cube"
        );
        assert_eq!(
            preferred_label_with(true, "Ion cube", Some("PrecursorIonCrystal"), Some(42)),
            "PrecursorIonCrystal [42]"
        );
        assert_eq!(
            preferred_label_with(true, "Ion cube", Some("PrecursorIonCrystal [42]"), Some(42)),
            "PrecursorIonCrystal [42]"
        );
        assert_eq!(
            preferred_label_with(true, "Ion cube", Some("PrecursorIonCrystal"), None),
            "PrecursorIonCrystal"
        );
        assert_eq!(
            preferred_label_with(true, "Ion cube", None, Some(42)),
            "[42]"
        );
        assert_eq!(
            preferred_label_with(true, "Ion cube", Some("  "), None),
            "Ion cube"
        );
    }
}
