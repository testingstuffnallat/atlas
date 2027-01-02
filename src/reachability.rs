//! Conservative reachability evidence joined from files Atlas already
//! imports. This never deletes imported entries: it only decides whether
//! an entry belongs behind the unused-entry filters.
//!
//! A scanner prefab existing is not proof that the object can be found.
//! For a resource-like scanner target, Atlas therefore requires positive
//! evidence from at least one recovered route before treating it as
//! obtainable: a fixed world placement or spawn candidate, a current
//! crafting output or use, a field-guide source, or a blueprint route.
//! Classification by absence is allowed only when every evidence file is
//! present, bounded, schema-valid, nonempty where the producer guarantees
//! records, and coherent with the other files. Nested malformation, stale
//! cross-references, a manifest hash mismatch, or a file changing while it
//! is read all fail safe: nothing is hidden by this graph. Authored scene
//! objects, creatures, fragments and story objects are not classified by
//! absence from the world-entity list alone; the Encyclopedia caller
//! additionally requires resource components before applying the resource
//! rule. A merged prefab identity (`prefab_data`) proves a prefab
//! exists, not that it is placed, so placement routes use placed
//! evidence only: metadata types and spawn candidates, non-prefab
//! identifiers, and winnable TechFragment rolls from tech-info.
//! That roll evidence is complete only when the extractor scanned
//! every host dump and parsed every TechFragment component; an
//! import without that coverage marker is incomplete evidence
//! until Item Properties and Filters is reimported.
//!
//! Completeness is per leg, not all-or-nothing. Each leg is one
//! imported route source (world placement, recipes, field-guide
//! sources, blueprint records, fragment placements, tech-info
//! shape), and a classification by absence may run when every leg
//! it actually reads is complete. A crafted row with no blueprint
//! record at all, no default blueprint, no field-guide source and
//! no routed ingredient use is therefore unused even without
//! fragment evidence: fragment rolls could only have rescued it
//! through a blueprint record it does not have, or through a
//! routed user, and potential routed use (a user whose own route
//! fragment evidence could still prove) keeps it visible. A row
//! with a scan route stays visible until the fragment leg is
//! complete, because its fragment may be placed by a roll the
//! old import never recorded. Raw rows likewise stay visible
//! while placement evidence is incomplete. Every incomplete leg
//! records why (file, marker, import section) so Crafting,
//! Encyclopedia and Blueprints can show a reimport notice instead
//! of presenting unclassified rows as current.

use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::SystemTime,
};

const MAX_EVIDENCE_BYTES: u64 = 64 * 1024 * 1024;
/// Evidence files in load order. Field guide and planning
/// evidence arrive as split parts; completeness requires every
/// part, so a missing part hides nothing.
const EVIDENCE_FILES: [&str; 8] = [
    "metadata.json",
    "entity-identifiers.json",
    "recipes.json",
    "food-rules.json",
    "garden-rules.json",
    "renewable-rules.json",
    "blueprint-rules.json",
    "tech-info.json",
];
const MAX_CACHED_ROOTS: usize = 4;

/// Why one evidence leg is incomplete: the import section that
/// produces it, and the file or marker that is missing, stale or
/// malformed. Screens name the section in a reimport notice and
/// carry the detail on hover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EvidenceGap {
    pub(crate) section: String,
    pub(crate) detail: String,
}

/// One completeness flag per evidence leg. `complete` on
/// [`Evidence`] is every leg; the crafted-row classification
/// reads only the recipe, sourced and blueprint legs.
#[derive(Clone, Copy, Debug, Default)]
struct Legs {
    placement: bool,
    recipes: bool,
    sourced: bool,
    blueprint: bool,
    fragment: bool,
    tech_info_shape: bool,
}

impl Legs {
    fn all(self) -> bool {
        self.placement
            && self.recipes
            && self.sourced
            && self.blueprint
            && self.fragment
            && self.tech_info_shape
    }
    /// The legs a crafted row's absence proof reads: its recipe,
    /// field-guide sources, and blueprint records (including the
    /// databox context marker, without which a databox route may
    /// be missing rather than absent).
    fn crafted(self) -> bool {
        self.recipes && self.sourced && self.blueprint
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Evidence {
    complete: bool,
    legs: Legs,
    gaps: Vec<EvidenceGap>,
    placed_techs: BTreeSet<String>,
    current_recipe_techs: BTreeSet<String>,
    current_crafted_techs: BTreeSet<String>,
    current_recipe_uses: BTreeSet<String>,
    legacy_recipe_techs: BTreeSet<String>,
    raw_recipe_techs: BTreeSet<String>,
    sourced_techs: BTreeSet<String>,
    blueprint_techs: BTreeSet<String>,
    reachable_blueprint_techs: BTreeSet<String>,
    /// Every TechType with a blueprint route record, reachable or
    /// not, and every default blueprint. A crafted row in neither
    /// set has no unlock route fragment evidence could prove.
    blueprint_record_techs: BTreeSet<String>,
    default_blueprint_techs: BTreeSet<String>,
    /// Over-approximation of routed ingredient use and staged
    /// Constructor routing while evidence is incomplete: a user
    /// counts when fragment evidence could still prove its route
    /// (a scan or analysis record), so absence of potential use
    /// is proof no completed evidence would route the row.
    potential_reachable_blueprint_techs: BTreeSet<String>,
    potential_recipe_uses: BTreeSet<String>,
    potential_staged_techs: BTreeSet<String>,
    /// TechTypes with any crafted recipe, legacy or current.
    crafted_recipe_techs: BTreeSet<String>,
    constructor_techs: BTreeSet<String>,
    staged_techs: BTreeSet<String>,
}

#[derive(Clone, PartialEq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    is_file: bool,
    is_symlink: bool,
}

struct LoadedJson {
    value: Value,
    len: u64,
    sha256: String,
}

struct CachedEvidence {
    stamps: Vec<Option<Stamp>>,
    evidence: Arc<Evidence>,
}

static CACHE: OnceLock<Mutex<Vec<(PathBuf, CachedEvidence)>>> = OnceLock::new();

impl Evidence {
    pub(crate) fn load(root: &Path) -> Self {
        (*Self::load_cached(root)).clone()
    }

    /// Encyclopedia and Crafting reload independently, but they read the
    /// same evidence files from the same dataset. Share one parsed
    /// snapshot per dataset root, keyed by the stamps of those files and
    /// the manifest. A changed stamp is a cache miss, so an import that
    /// replaces evidence cannot leave either screen classifying from the
    /// previous generation.
    fn load_cached(root: &Path) -> Arc<Self> {
        let root_key = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let stamps = evidence_stamps(root);
        if let Some(evidence) = cached_evidence(&root_key, &stamps) {
            return evidence;
        }

        let manifest = read_loaded_json(root, "manifest.json");
        let loaded: Vec<Option<LoadedJson>> = EVIDENCE_FILES
            .iter()
            .map(|name| read_loaded_json(root, name))
            .collect();
        let value = |index: usize| loaded[index].as_ref().map(|file| &file.value);
        // Only blueprint rules feed planning evidence; only the
        // three field-guide parts feed sourced evidence.
        let (field_guide, guide_parts) =
            crate::split_data::merge_field_guide(value(3), value(4), value(5));
        let (planning, planning_parts) =
            crate::split_data::merge_planning(value(6), None, None, None);
        let mut evidence = Self::from_values_complete(
            value(0),
            value(1),
            value(2),
            (!field_guide.is_null()).then_some(&field_guide),
            (!planning.is_null()).then_some(&planning),
            value(7),
            (guide_parts, planning_parts),
        );
        // Manifest coherence covers exactly the files the merged
        // evidence relied on, leg by leg: a stale tech-info file
        // breaks only the legs that read it, a stale recipes file
        // only the recipe leg, and so on. A manifest that does not
        // describe this dataset at all breaks every leg.
        let (manifest_gaps, incoherent, manifest_self_incoherent) =
            manifest_coherence(manifest.as_ref(), stamps[0].is_some(), value(0), &loaded);
        if manifest_self_incoherent {
            evidence.legs = Legs::default();
        } else {
            let coherent = |name: &str| !incoherent.contains(name);
            evidence.legs.placement &=
                coherent("metadata.json") && coherent("entity-identifiers.json");
            evidence.legs.recipes &= coherent("recipes.json");
            evidence.legs.sourced &= coherent("food-rules.json")
                && coherent("garden-rules.json")
                && coherent("renewable-rules.json");
            evidence.legs.blueprint &= coherent("blueprint-rules.json");
            evidence.legs.fragment &= coherent("tech-info.json");
            evidence.legs.tech_info_shape &= coherent("tech-info.json");
        }
        evidence.gaps.extend(manifest_gaps);
        evidence.complete = evidence.legs.all();
        // If any file changed while the snapshot was being read, the
        // values may come from different generations. Fail safe and do
        // not cache the unstable snapshot.
        let stable = evidence_stamps(root) == stamps;
        if !stable {
            evidence.legs = Legs::default();
            evidence.complete = false;
            evidence.gaps.push(EvidenceGap {
                section: "Import Data".into(),
                detail: "Evidence files changed while they were being read".into(),
            });
        }
        let evidence = Arc::new(evidence);
        if stable {
            store_cached_evidence(root_key, stamps, evidence.clone());
        }
        evidence
    }

    #[cfg(test)]
    fn from_values(
        metadata: Option<&Value>,
        identifiers: Option<&Value>,
        recipes: Option<&Value>,
        field_guide: Option<&Value>,
        planning: Option<&Value>,
        tech_info: Option<&Value>,
    ) -> Self {
        Self::from_values_complete(
            metadata,
            identifiers,
            recipes,
            field_guide,
            planning,
            tech_info,
            (
                crate::split_data::FieldGuideParts {
                    food: true,
                    garden: true,
                    renewable: true,
                },
                crate::split_data::PlanningParts {
                    blueprint: true,
                    ..Default::default()
                },
            ),
        )
    }

    fn from_values_complete(
        metadata: Option<&Value>,
        identifiers: Option<&Value>,
        recipes: Option<&Value>,
        field_guide: Option<&Value>,
        planning: Option<&Value>,
        tech_info: Option<&Value>,
        parts: (
            crate::split_data::FieldGuideParts,
            crate::split_data::PlanningParts,
        ),
    ) -> Self {
        let (legs, gaps) = validate_evidence(
            metadata,
            identifiers,
            recipes,
            field_guide,
            planning,
            tech_info,
            parts,
        );
        let mut evidence = Self {
            complete: legs.all(),
            legs,
            gaps,
            ..Self::default()
        };

        if let Some(metadata) = metadata {
            let types = metadata["types"].as_array().into_iter().flatten();
            for entity in types.clone() {
                if let Some(tech) = entity["tech"].as_str().filter(|tech| !tech.is_empty()) {
                    evidence.placed_techs.insert(tech.to_owned());
                }
            }
            let type_techs: Vec<Option<&str>> = types
                .map(|entity| entity["tech"].as_str().filter(|tech| !tech.is_empty()))
                .collect();
            for candidate in metadata["candidates"]
                .as_object()
                .into_iter()
                .flat_map(|candidates| candidates.values())
                .filter_map(Value::as_array)
                .flatten()
            {
                if let Some(tech) = candidate["entity"]
                    .as_u64()
                    .and_then(|index| usize::try_from(index).ok())
                    .and_then(|index| type_techs.get(index))
                    .copied()
                    .flatten()
                {
                    evidence.placed_techs.insert(tech.to_owned());
                }
            }
        }
        // Metadata types and spawn candidates are placement.
        if let Some(identifiers) = identifiers.and_then(Value::as_object) {
            for identifier in identifiers.values() {
                if let Some(tech) = identifier["tech_name"]
                    .as_str()
                    .filter(|tech| !tech.is_empty())
                {
                    // `prefab_data` entries are identity fill-ins
                    // merged from the prefab dump for every TechType
                    // prefab, placed or not (cut biome eggs carry
                    // one); they prove a prefab exists, not that it
                    // is placed. Every other source is derived from
                    // a world metadata type, so it is placement.
                    if identifier["source"].as_str() != Some("prefab_data") {
                        evidence.placed_techs.insert(tech.to_owned());
                    }
                }
            }
        }

        // Winnable TechFragment rolls are placement: the host
        // prefab is placed, and a roll that can actually win
        // spawns its TechType there. Sequential semantics: a roll
        // is evidence only when its chance is positive and no
        // earlier roll always wins (chance >= 1, since the game
        // tests Random.value <= chance); the fallback is evidence
        // only when every roll can fail. An unknown outcome is
        // not evidence, but its chance mass still shadows later
        // rolls exactly as the game rolls it. Coverage is gated
        // in validate_tech_info, so records here are complete.
        if let Some(records) =
            tech_info.and_then(|value| value["fragment_placements"]["records"].as_array())
        {
            for record in records {
                let mut shadowed = false;
                for roll in record["rolls"].as_array().into_iter().flatten() {
                    let chance = roll["chance"].as_f64().unwrap_or(0.0);
                    if !shadowed
                        && chance > 0.0
                        && let Some(tech) = roll["tech"].as_str().filter(|tech| !tech.is_empty())
                    {
                        evidence.placed_techs.insert(tech.to_owned());
                    }
                    if chance >= 1.0 {
                        shadowed = true;
                    }
                }
                if !shadowed
                    && let Some(tech) = record["fallback"]["tech"]
                        .as_str()
                        .filter(|tech| !tech.is_empty())
                {
                    evidence.placed_techs.insert(tech.to_owned());
                }
            }
        }

        let mut recipe_use_edges: Vec<(String, String)> = Vec::new();
        if let Some(recipes) = recipes.and_then(Value::as_array) {
            let tech_by_recipe: BTreeMap<&str, &str> = recipes
                .iter()
                .filter_map(|recipe| Some((recipe["id"].as_str()?, recipe["tech_type"].as_str()?)))
                .collect();
            for recipe in recipes {
                let Some(tech) = recipe["tech_type"].as_str().filter(|tech| !tech.is_empty())
                else {
                    continue;
                };
                // Blacklisted is a legacy signal on its own, even
                // when an import's legacy flag was narrowed by a
                // station-menu listing.
                let legacy = recipe["legacy"].as_bool().unwrap_or(false)
                    || recipe["blacklisted"].as_bool().unwrap_or(false);
                let ingredients = recipe["ingredients"].as_array();
                if legacy {
                    evidence.legacy_recipe_techs.insert(tech.to_owned());
                } else {
                    evidence.current_recipe_techs.insert(tech.to_owned());
                    if recipe["category"].as_str() == Some("Constructor") {
                        evidence.constructor_techs.insert(tech.to_owned());
                    }
                    if ingredients.is_some_and(|ingredients| !ingredients.is_empty()) {
                        evidence.current_crafted_techs.insert(tech.to_owned());
                    }
                    for ingredient in ingredients.into_iter().flatten() {
                        if let Some(ingredient_tech) = ingredient["item"]
                            .as_str()
                            .and_then(|id| tech_by_recipe.get(id))
                        {
                            recipe_use_edges.push((tech.to_owned(), (*ingredient_tech).to_owned()));
                        }
                    }
                }
                if ingredients.is_some_and(|ingredients| ingredients.is_empty()) {
                    evidence.raw_recipe_techs.insert(tech.to_owned());
                }
                if ingredients.is_some_and(|ingredients| !ingredients.is_empty()) {
                    evidence.crafted_recipe_techs.insert(tech.to_owned());
                }
            }
        }

        if let Some(field_guide) = field_guide {
            for resource in field_guide["resources"].as_array().into_iter().flatten() {
                let Some(tech) = resource["tech"].as_str().filter(|tech| !tech.is_empty()) else {
                    continue;
                };
                let has_source = resource["source"]
                    .as_array()
                    .is_some_and(|source| !source.is_empty());
                let category = resource["category"].as_str().unwrap_or("unknown");
                if has_source || category != "unknown" {
                    evidence.sourced_techs.insert(tech.to_owned());
                    // A sourced production/harvest record also proves
                    // its output items obtainable, even when the
                    // output's own record is unknown (knife samples,
                    // shed teeth, kicked-up chunks and similar).
                    for output in resource["outputs"].as_array().into_iter().flatten() {
                        if let Some(output) =
                            output["tech"].as_str().filter(|tech| !tech.is_empty())
                        {
                            evidence.sourced_techs.insert(output.to_owned());
                        }
                    }
                    for key in ["harvest_output_tech", "output_tech"] {
                        if let Some(output) = resource["statistics"][key]
                            .as_str()
                            .filter(|tech| !tech.is_empty())
                        {
                            evidence.sourced_techs.insert(output.to_owned());
                        }
                    }
                    for output in resource["statistics"]["chunk_yields"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .filter(|tech| !tech.is_empty())
                    {
                        evidence.sourced_techs.insert(output.to_owned());
                    }
                }
            }
            for food in field_guide["foods"].as_array().into_iter().flatten() {
                for key in ["tech", "plant_tech", "map_tech"] {
                    if let Some(tech) = food[key].as_str().filter(|tech| !tech.is_empty()) {
                        evidence.sourced_techs.insert(tech.to_owned());
                    }
                }
            }
        }

        // Ingredient use only routes an item when the using recipe
        // is itself routed. Cut recipes using each other must not
        // rescue each other, so uses are a fixpoint from routed
        // seeds, recomputed once blueprint/staged seeds are known.
        let routed_uses = |evidence: &Evidence| {
            let mut routed: BTreeSet<String> = evidence
                .sourced_techs
                .union(&evidence.reachable_blueprint_techs)
                .chain(evidence.staged_techs.iter())
                .cloned()
                .collect();
            let mut uses = BTreeSet::new();
            loop {
                let mut progressed = false;
                for (user, ingredient) in &recipe_use_edges {
                    if routed.contains(user) && uses.insert(ingredient.clone()) {
                        routed.insert(ingredient.clone());
                        progressed = true;
                    }
                }
                if !progressed {
                    break;
                }
            }
            uses
        };
        evidence.current_recipe_uses = routed_uses(&evidence);
        if let Some(planning) = planning {
            for tech in planning["default_blueprints"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|tech| !tech.is_empty())
            {
                evidence.blueprint_techs.insert(tech.to_owned());
                evidence.reachable_blueprint_techs.insert(tech.to_owned());
                evidence.default_blueprint_techs.insert(tech.to_owned());
            }
            if let Some(blueprints) = planning["blueprints"].as_object() {
                // A blueprint route in the PDA tables is not proof the
                // route can be reached: cut content keeps its fragment
                // scan record after the fragment stops being placed.
                // A route therefore counts only when its target is
                // reachable from evidence already imported. A scan or
                // analysis target is reachable when it is placed or a
                // spawn candidate, has a field-guide source, is used
                // by a current recipe, or its own blueprint is
                // reachable. Two authored records also prove a scan
                // target is current even though authored interior
                // objects and many fragments have no world-entity
                // record: a scan route naming an encyclopedia entry,
                // and a scan route for the TechType itself. A location
                // route is an imported databox site, which is placement
                // evidence. An event route with mode 0 (Locked) only
                // reveals the blueprint as locked at zero progress; it
                // does not unlock it. A
                // legacy event route without a mode is unknown, so it
                // does not rescue an entry either. Compound routes
                // need every prerequisite reachable. Iterate because
                // analysis and compound routes chain through other
                // blueprints.
                let target_reachable = |evidence: &Evidence, tech: &str, route: &Value| {
                    let target = route["tech"].as_str().unwrap_or("");
                    !target.is_empty()
                        && (target == tech
                            || evidence.placed_techs.contains(target)
                            || evidence.sourced_techs.contains(target)
                            || evidence.current_recipe_uses.contains(target)
                            || evidence.reachable_blueprint_techs.contains(target)
                            || route["encyclopedia"]
                                .as_str()
                                .is_some_and(|entry| !entry.is_empty()))
                };
                loop {
                    let mut progressed = false;
                    for (tech, routes) in blueprints {
                        if tech.is_empty() || evidence.reachable_blueprint_techs.contains(tech) {
                            continue;
                        }
                        let unlocks = routes.as_array().is_some_and(|routes| {
                            routes.iter().any(|route| match route["kind"].as_str() {
                                Some("scan" | "analysis") => {
                                    target_reachable(&evidence, tech, route)
                                }
                                Some("location") => true,
                                Some("event") => route["mode"].as_i64() == Some(1),
                                Some("compound") => {
                                    route["requires"].as_array().is_some_and(|requires| {
                                        !requires.is_empty()
                                            && requires.iter().all(|required| {
                                                required.as_str().is_some_and(|required| {
                                                    evidence
                                                        .reachable_blueprint_techs
                                                        .contains(required)
                                                })
                                            })
                                    })
                                }
                                _ => false,
                            })
                        });
                        if unlocks {
                            evidence.reachable_blueprint_techs.insert(tech.clone());
                            progressed = true;
                        }
                    }
                    if !progressed {
                        break;
                    }
                }
                evidence
                    .blueprint_techs
                    .extend(evidence.reachable_blueprint_techs.iter().cloned());
                evidence
                    .blueprint_record_techs
                    .extend(blueprints.keys().filter(|tech| !tech.is_empty()).cloned());
                // Potential reachability over-approximates what
                // completing the fragment leg could prove: any
                // scan or analysis record naming a target could
                // turn out to be placed by a fragment roll, and
                // compound routes chain through potential
                // prerequisites. Event routes without a mode are
                // potential only while the blueprint leg itself is
                // incomplete; with that leg complete the missing
                // mode is known-unknown, not a route.
                let mut potential = evidence.reachable_blueprint_techs.clone();
                loop {
                    let mut progressed = false;
                    for (tech, routes) in blueprints {
                        if tech.is_empty() || potential.contains(tech) {
                            continue;
                        }
                        let unlocks = routes.as_array().is_some_and(|routes| {
                            routes.iter().any(|route| match route["kind"].as_str() {
                                Some("scan" | "analysis") => route["tech"]
                                    .as_str()
                                    .is_some_and(|target| !target.is_empty()),
                                Some("location") => true,
                                Some("event") => {
                                    route["mode"].as_i64() == Some(1)
                                        || (route["mode"].is_null() && !evidence.legs.blueprint)
                                }
                                Some("compound") => {
                                    route["requires"].as_array().is_some_and(|requires| {
                                        !requires.is_empty()
                                            && requires.iter().all(|required| {
                                                required.as_str().is_some_and(|required| {
                                                    potential.contains(required)
                                                })
                                            })
                                    })
                                }
                                _ => false,
                            })
                        });
                        if unlocks {
                            potential.insert(tech.clone());
                            progressed = true;
                        }
                    }
                    if !progressed {
                        break;
                    }
                }
                evidence.potential_reachable_blueprint_techs = potential;
            }
        }
        if evidence.potential_reachable_blueprint_techs.is_empty() {
            evidence.potential_reachable_blueprint_techs =
                evidence.reachable_blueprint_techs.clone();
        }
        // No tech-info leg: a scanner record ("Blueprint
        // unlocked" / "Fragments to unlock") survives for cut
        // content exactly like an unreachable blueprint route, so
        // it rescued cut fragment TechTypes (the audit's
        // TransfuserFragment class) while genuine fragments are
        // already routed by placed or rolled placement evidence.
        // Constructor recipes are offered through a staged
        // construction flow: later stages have no blueprint, world,
        // ingredient or field-guide route of their own, and become
        // available once the construction platform does. Atlas does
        // not import the stage relationship itself, so when any
        // current Constructor recipe has a route besides its own
        // recipe, every current Constructor recipe counts as routed
        // through that flow. No piece names are listed; the category
        // is the imported CraftData category. See
        // docs/TARGETED_RULES.md.
        if evidence
            .constructor_techs
            .iter()
            .any(|tech| evidence.has_route_besides_own_recipe(tech))
        {
            evidence.staged_techs = evidence.constructor_techs.clone();
        }
        evidence.current_recipe_uses = routed_uses(&evidence);
        // Potential routed use and staged routing, the same
        // fixpoints seeded with potential blueprint reachability.
        // A crafted row with no potential use cannot gain a routed
        // user when the fragment leg completes, which is what
        // makes its absence proof independent of that leg.
        let potential_uses = |evidence: &Evidence, staged: &BTreeSet<String>| {
            let mut routed: BTreeSet<String> = evidence
                .sourced_techs
                .union(&evidence.potential_reachable_blueprint_techs)
                .chain(staged.iter())
                .cloned()
                .collect();
            let mut uses = BTreeSet::new();
            loop {
                let mut progressed = false;
                for (user, ingredient) in &recipe_use_edges {
                    if routed.contains(user) && uses.insert(ingredient.clone()) {
                        routed.insert(ingredient.clone());
                        progressed = true;
                    }
                }
                if !progressed {
                    break;
                }
            }
            uses
        };
        evidence.potential_staged_techs = evidence.staged_techs.clone();
        evidence.potential_recipe_uses =
            potential_uses(&evidence, &evidence.potential_staged_techs.clone());
        if evidence.constructor_techs.iter().any(|tech| {
            evidence.potential_recipe_uses.contains(tech)
                || evidence.sourced_techs.contains(tech)
                || evidence.potential_reachable_blueprint_techs.contains(tech)
        }) {
            evidence.potential_staged_techs = evidence.constructor_techs.clone();
            evidence.potential_recipe_uses =
                potential_uses(&evidence, &evidence.potential_staged_techs.clone());
        }
        evidence
    }

    /// Positive evidence of a normal route: world placement or spawn,
    /// a current crafting output or ingredient use, a field-guide
    /// source (including food records for cooked and cured items), or
    /// a blueprint route.
    pub(crate) fn has_positive_route(&self, tech: &str) -> bool {
        self.placed_techs.contains(tech)
            || self.current_crafted_techs.contains(tech)
            || self.current_recipe_uses.contains(tech)
            || self.sourced_techs.contains(tech)
            || self.blueprint_techs.contains(tech)
    }

    /// Route strong enough to override a legacy/blacklist signal:
    /// a field-guide source, a reachable blueprint, use by a routed
    /// recipe. A current recipe for the same TechType does not
    /// rescue a legacy duplicate row of it. World
    /// placement, the recipe itself, and an unreachable blueprint
    /// record (fragment counts in tech info) do not override it:
    /// cut content keeps all three.
    fn has_strong_route(&self, tech: &str) -> bool {
        self.sourced_techs.contains(tech)
            || self.reachable_blueprint_techs.contains(tech)
            || self.current_recipe_uses.contains(tech)
    }

    /// Strong route fragment evidence could still prove: sourced
    /// already, a blueprint record whose scan target a fragment
    /// roll could place, or use by a recipe routed that way.
    fn has_potential_strong_route(&self, tech: &str) -> bool {
        self.sourced_techs.contains(tech)
            || self.potential_reachable_blueprint_techs.contains(tech)
            || self.potential_recipe_uses.contains(tech)
    }

    /// The crafted-row absence proof that does not read fragment
    /// or placement evidence: the recipe, sourced and blueprint
    /// legs are complete, and the row has no blueprint record at
    /// all, is not a default blueprint, is not field-guide
    /// sourced, has no potential routed ingredient use, and is
    /// not potentially staged. Completing the fragment leg
    /// cannot rescue such a row, because every route fragment
    /// rolls feed (a scan target, a routed user, a staged
    /// platform) is already excluded. A row with a scan record
    /// fails this test and stays visible until evidence is
    /// complete.
    fn crafted_row_is_unused_without_fragment_evidence(&self, tech: &str) -> bool {
        self.legs.crafted()
            && !tech.is_empty()
            && !self.blueprint_record_techs.contains(tech)
            && !self.default_blueprint_techs.contains(tech)
            && !self.sourced_techs.contains(tech)
            && !self.potential_recipe_uses.contains(tech)
            && !self.potential_staged_techs.contains(tech)
    }

    /// TechType-level form of the crafted-row proof: the TechType
    /// is represented by a current crafted recipe or only by
    /// legacy crafted recipes, and the row proof above holds.
    fn crafted_tech_is_unused_without_fragment_evidence(&self, tech: &str) -> bool {
        self.crafted_recipe_techs.contains(tech)
            && (self.current_crafted_techs.contains(tech)
                || (self.legacy_recipe_techs.contains(tech)
                    && !self.current_recipe_techs.contains(tech)))
            && self.crafted_row_is_unused_without_fragment_evidence(tech)
    }

    /// A resource with a scanner/prefab record but no recovered normal
    /// route into the world or current crafting graph.
    pub(crate) fn resource_is_unobtainable(&self, tech: &str) -> bool {
        self.complete && !tech.is_empty() && !self.has_positive_route(tech)
    }

    /// Whether a TechType itself is only represented by legacy
    /// recipes, by an unobtainable raw-material record, or by a
    /// crafted recipe with no route besides its own recipe
    /// existing. The crafted leg matches Crafting: cut recipes
    /// that keep their CraftData category are not legacy-flagged,
    /// so a legacy/raw-only rule left their Encyclopedia reference
    /// rows showing as current. A legacy flag alone does not
    /// override positive route evidence: Below Zero cooked and
    /// cured fish carry field-guide food records and ingredient
    /// transformations even when an older import marked their
    /// recipes legacy, and labelling them unused was wrong.
    /// With incomplete evidence only the crafted-row proof that
    /// does not read the incomplete legs classifies here; a
    /// legacy flag alone does not, because the flag itself can be
    /// an artefact of a stale or partial import. A TechType with
    /// no recipe record at all (creature, fragment, story object)
    /// is never classified here.
    pub(crate) fn tech_is_unused(&self, tech: &str) -> bool {
        if !self.complete {
            return self.crafted_tech_is_unused_without_fragment_evidence(tech);
        }
        (self.legacy_recipe_techs.contains(tech)
            && !self.current_recipe_techs.contains(tech)
            && !self.has_strong_route(tech))
            || (self.raw_recipe_techs.contains(tech) && self.resource_is_unobtainable(tech))
            || (self.current_crafted_techs.contains(tech)
                && !self.has_route_besides_own_recipe(tech))
    }

    /// Whether a blueprint route to this TechType is actually
    /// reachable in the imported evidence, as opposed to a route
    /// record surviving for cut content (an unplaced fragment, an
    /// unreachable analysis trigger, a locked-only reveal).
    /// Callers must check `is_complete` first: with incomplete
    /// evidence this is absence of evidence, not evidence of
    /// absence.
    pub(crate) fn blueprint_is_reachable(&self, tech: &str) -> bool {
        self.reachable_blueprint_techs.contains(tech)
    }

    /// A fuel-table entry with no placed/sourced/crafted route and
    /// no current recipe is unused/unobtainable in normal play: cut
    /// biome eggs and similar table leftovers have neither, only a
    /// `prefab_data` identity record. Current crafted fuels and
    /// sourced/placed/ingredient fuels stay visible. Incomplete
    /// evidence hides nothing.
    pub(crate) fn fuel_is_unused(&self, tech: &str) -> bool {
        self.complete
            && !tech.is_empty()
            && !self.placed_techs.contains(tech)
            && !self.current_crafted_techs.contains(tech)
            && !self.current_recipe_uses.contains(tech)
            && !self.sourced_techs.contains(tech)
            && !self.blueprint_techs.contains(tech)
            && !self.current_recipe_techs.contains(tech)
    }

    /// Whether a material offered in a picker is unused/legacy: a
    /// legacy-only record, a raw record with no recovered route, or
    /// a crafted resource with no route besides its own recipe
    /// existing. Positive route evidence wins. With incomplete
    /// evidence only the crafted-row proof that does not read the
    /// incomplete legs hides a material.
    pub(crate) fn material_is_unused(&self, tech: &str) -> bool {
        if tech.is_empty() {
            return false;
        }
        if !self.complete {
            return self.crafted_tech_is_unused_without_fragment_evidence(tech);
        }
        if self.legacy_recipe_techs.contains(tech)
            && !self.current_recipe_techs.contains(tech)
            && !self.has_strong_route(tech)
        {
            return true;
        }
        if self.current_crafted_techs.contains(tech) {
            !self.has_route_besides_own_recipe(tech)
        } else {
            self.resource_is_unobtainable(tech)
        }
    }

    /// Whether every evidence leg is complete.
    pub(crate) fn is_complete(&self) -> bool {
        self.complete
    }

    /// Short reimport notice for screens that classify by this
    /// evidence, or `None` when evidence is complete. The badge
    /// label is fixed; this is its hover text: the Import Data
    /// button that remedies each gap, then the file or marker
    /// behind it. No explainer paragraph on the screen itself.
    /// Section labels alone do not name a button (Item Properties
    /// and Filters has no row of its own; Map Features → Map
    /// Objects reimports it), so each label resolves through the
    /// registry checkboxes to the row that owns it.
    pub(crate) fn reimport_notice(&self) -> Option<String> {
        if self.complete {
            return None;
        }
        if self.gaps.is_empty() {
            return Some("Unused classification is incomplete.\nReimport in Import Data.".into());
        }
        let mut targets: Vec<String> = Vec::new();
        for gap in &self.gaps {
            // One gap may name several sections together
            // (Food/Water, Garden, Resource Renewal).
            for label in gap.section.split(", ") {
                let target = import_data_target(label);
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
        }
        let details: Vec<&str> = self.gaps.iter().map(|gap| gap.detail.as_str()).collect();
        Some(format!(
            "Unused classification is incomplete.\nReimport {}.\n{}",
            targets.join(", "),
            details.join("\n")
        ))
    }

    /// A route to this TechType other than its own recipe existing:
    /// use as an ingredient in a current recipe, a field-guide
    /// source, or a reachable blueprint route. Listing in a
    /// crafting menu alone is not a route: the game only offers a
    /// menu node once its blueprint is known, and cut upgrades can
    /// stay listed in a station scheme after their databox or
    /// fragment route is removed, so menu membership without an
    /// unlock route proves nothing. Databox unlocks count through
    /// their location route, and planning evidence without databox
    /// context is incomplete, so missing databox data hides
    /// nothing. World placement alone
    /// does not count for a crafted row: cut recipes keep their
    /// CraftData category, so the extractor's legacy flag (no
    /// category, or blacklisted) misses them, and the finished object
    /// still existing as wreck decoration does not prove the game
    /// ever offers the recipe. Counting the recipe itself as a route
    /// made them look obtainable for the same reason. Placement
    /// remains a route for raw rows through `has_positive_route`.
    fn has_route_besides_own_recipe(&self, tech: &str) -> bool {
        self.current_recipe_uses.contains(tech)
            || self.sourced_techs.contains(tech)
            || self.reachable_blueprint_techs.contains(tech)
            || self.staged_techs.contains(tech)
    }

    /// Crafting rows carry their own legacy flag; a current raw row can
    /// still be unused when the reachability graph finds no route to it.
    /// As above, positive route evidence wins over the legacy flag. A
    /// crafted row with no route besides its own recipe is unused
    /// whether or not the extractor flagged it legacy, matching
    /// Blueprints, which already hide rows with no recovered unlock
    /// route. With incomplete evidence a crafted row still hides
    /// when the absence proof does not read the incomplete legs
    /// (no blueprint record, not default, not sourced, no
    /// potential routed use); a scan-route row and every raw row
    /// stay visible until evidence is complete.
    pub(crate) fn recipe_is_unused(&self, tech: &str, legacy: bool, has_ingredients: bool) -> bool {
        if tech.is_empty() {
            return false;
        }
        if !self.complete {
            return has_ingredients && self.crafted_row_is_unused_without_fragment_evidence(tech);
        }
        if legacy && !self.has_strong_route(tech) {
            return true;
        }
        if has_ingredients {
            !self.has_route_besides_own_recipe(tech)
        } else {
            self.resource_is_unobtainable(tech)
        }
    }

    /// Whether a Crafting row belongs in the hidden Legacy group:
    /// classified unused, or flagged legacy while evidence is
    /// incomplete and no strong route (definite or potential)
    /// rescues it. The flag alone groups only then, so a sourced
    /// legacy row (Below Zero cooked and cured fish) and a
    /// scan-route legacy row stay visible until evidence is
    /// complete, under the screen's reimport notice.
    pub(crate) fn recipe_groups_as_legacy(
        &self,
        tech: &str,
        legacy: bool,
        has_ingredients: bool,
    ) -> bool {
        self.recipe_is_unused(tech, legacy, has_ingredients)
            || (legacy && !self.complete && !self.has_potential_strong_route(tech))
    }

    #[cfg(test)]
    pub(crate) fn complete_for_test(
        world_techs: &[&str],
        current_recipe_uses: &[&str],
        sourced_techs: &[&str],
        blueprint_techs: &[&str],
    ) -> Self {
        let set = |techs: &[&str]| {
            techs
                .iter()
                .map(|tech| (*tech).to_owned())
                .collect::<BTreeSet<String>>()
        };
        Self {
            complete: true,
            legs: Legs {
                placement: true,
                recipes: true,
                sourced: true,
                blueprint: true,
                fragment: true,
                tech_info_shape: true,
            },
            placed_techs: set(world_techs),
            current_recipe_uses: set(current_recipe_uses),
            potential_recipe_uses: set(current_recipe_uses),
            sourced_techs: set(sourced_techs),
            blueprint_techs: set(blueprint_techs),
            reachable_blueprint_techs: set(blueprint_techs),
            potential_reachable_blueprint_techs: set(blueprint_techs),
            blueprint_record_techs: set(blueprint_techs),
            ..Self::default()
        }
    }

    /// Incomplete evidence carrying only field-guide sources, for
    /// screens testing that a sourced legacy row stays visible.
    #[cfg(test)]
    pub(crate) fn sourced_incomplete_for_test(sourced_techs: &[&str]) -> Self {
        Self {
            sourced_techs: sourced_techs
                .iter()
                .map(|tech| (*tech).to_owned())
                .collect(),
            ..Self::default()
        }
    }
}

fn evidence_stamps(root: &Path) -> Vec<Option<Stamp>> {
    std::iter::once("manifest.json")
        .chain(EVIDENCE_FILES)
        .map(|name| stamp_path(&root.join(name)))
        .collect()
}

fn stamp_path(path: &Path) -> Option<Stamp> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    Some(Stamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
        created: metadata.created().ok(),
        is_file: metadata.is_file(),
        is_symlink: metadata.file_type().is_symlink(),
    })
}

fn cached_evidence(root: &Path, stamps: &[Option<Stamp>]) -> Option<Arc<Evidence>> {
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    let mut cache = cache.lock().unwrap_or_else(|error| error.into_inner());
    let position = cache
        .iter()
        .position(|(cached_root, cached)| cached_root == root && cached.stamps == stamps)?;
    let entry = cache.remove(position);
    let evidence = entry.1.evidence.clone();
    cache.push(entry);
    Some(evidence)
}

fn store_cached_evidence(root: PathBuf, stamps: Vec<Option<Stamp>>, evidence: Arc<Evidence>) {
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    let mut cache = cache.lock().unwrap_or_else(|error| error.into_inner());
    cache.retain(|(cached_root, _)| cached_root != &root);
    cache.push((root, CachedEvidence { stamps, evidence }));
    while cache.len() > MAX_CACHED_ROOTS {
        cache.remove(0);
    }
}

fn read_loaded_json(root: &Path, name: &str) -> Option<LoadedJson> {
    let bytes = read_bounded_bytes(&root.join(name), MAX_EVIDENCE_BYTES)?;
    let value = serde_json::from_slice(&bytes).ok()?;
    Some(LoadedJson {
        value,
        len: bytes.len() as u64,
        sha256: sha256_hex(&bytes),
    })
}

/// Read at most `limit` bytes from a regular, non-symlink file. The
/// metadata length is only an early rejection: the actual read is capped
/// at `limit + 1`, so a file that grows between stat and read cannot
/// allocate without bound.
fn read_bounded_bytes(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > limit {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let opened = file.metadata().ok()?;
    if !opened.is_file() || opened.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

/// Import section that produces one evidence file, named in
/// reimport notices. Labels match the Import Data sections.
fn section_for_file(name: &str) -> &'static str {
    match name {
        "metadata.json" => "Objects and Biomes",
        "entity-identifiers.json" | "tech-info.json" => "Item Properties and Filters",
        "recipes.json" => "Recipes",
        "food-rules.json" => "Food/Water",
        "garden-rules.json" => "Garden",
        "renewable-rules.json" => "Resource Renewal",
        "blueprint-rules.json" => "Blueprints",
        _ => "Import Data",
    }
}

/// The Import Data row whose Reimport button remedies one
/// section label, derived from the registry checkboxes naming
/// the section. The Map checkboxes sit inside the Map Features
/// card, so their path names the card first. A label no checkbox
/// owns falls back to the label itself.
fn import_data_target(label: &str) -> String {
    let registry = crate::import_registry::registry();
    let Some(part) = registry.sections.iter().find(|part| part.label == label) else {
        return label.to_owned();
    };
    let Some(checkbox) = registry
        .checkboxes
        .iter()
        .find(|checkbox| checkbox.sections.iter().any(|key| key == &part.key))
    else {
        return label.to_owned();
    };
    if checkbox.id.starts_with("map-") {
        format!("Map Features → {} ({label})", checkbox.label)
    } else {
        format!("{} ({label})", checkbox.label)
    }
}

fn gap(section: &str, detail: String) -> EvidenceGap {
    EvidenceGap {
        section: section.into(),
        detail,
    }
}

/// When a manifest is present it must describe this dataset: supported
/// schema, the same game as the world metadata, and, when it carries a
/// file index, the exact size and SHA-256 of every evidence file the
/// merged snapshot relied on. That is what stops evidence files left
/// over from another import or game being joined as if they were one
/// generation. A dataset with no manifest at all (an older import) is
/// judged by schema and cross-reference coherence alone. Returns the
/// gaps to show, the evidence files that do not match the manifest
/// (only their legs fail), and whether the manifest itself does not
/// describe this dataset (every leg fails).
fn manifest_coherence(
    manifest: Option<&LoadedJson>,
    manifest_present: bool,
    metadata: Option<&Value>,
    loaded: &[Option<LoadedJson>],
) -> (Vec<EvidenceGap>, BTreeSet<&'static str>, bool) {
    if !manifest_present {
        return (Vec::new(), BTreeSet::new(), false);
    }
    let self_gap = || {
        (
            vec![gap(
                "Import Data",
                "manifest.json does not describe this imported data".into(),
            )],
            BTreeSet::new(),
            true,
        )
    };
    let Some(manifest) = manifest.and_then(|file| file.value.as_object()) else {
        return self_gap();
    };
    if manifest.get("format_version").and_then(Value::as_u64) != Some(2) {
        return self_gap();
    }
    let Some(game_id) = manifest.get("game_id").and_then(Value::as_str) else {
        return self_gap();
    };
    if !matches!(game_id, "subnautica" | "below-zero") {
        return self_gap();
    }
    let metadata_game = match metadata.and_then(|value| value.get("game_id")) {
        None => "subnautica",
        Some(Value::String(id)) if id.is_empty() => "subnautica",
        Some(Value::String(id)) => id.as_str(),
        Some(_) => return self_gap(),
    };
    if metadata_game != game_id {
        return self_gap();
    }
    if let Some(source) = manifest.get("source_assembly_sha256")
        && !source.as_str().is_some_and(is_sha256_hex)
    {
        return self_gap();
    }
    if let Some(created) = manifest.get("created_unix")
        && created.as_u64().is_none()
    {
        return self_gap();
    }
    let Some(files) = manifest.get("files") else {
        return (Vec::new(), BTreeSet::new(), false);
    };
    let Some(files) = files.as_object() else {
        return self_gap();
    };
    // Files the merged evidence relied on: the four single files
    // always, each split part only when present (a missing part
    // already gaps its own section).
    let mut gaps = Vec::new();
    let mut incoherent = BTreeSet::new();
    for (index, name) in EVIDENCE_FILES.iter().enumerate() {
        let file = loaded[index].as_ref();
        if file.is_none() && (3..=6).contains(&index) {
            continue;
        }
        let matches = file.is_some_and(|file| {
            files
                .get(*name)
                .and_then(Value::as_object)
                .is_some_and(|entry| {
                    entry.get("bytes").and_then(Value::as_u64) == Some(file.len)
                        && entry
                            .get("sha256")
                            .and_then(Value::as_str)
                            .is_some_and(|hash| hash.eq_ignore_ascii_case(&file.sha256))
                })
        });
        if !matches {
            incoherent.insert(*name);
            // A missing file already gaps its section in
            // validation; only a present-but-stale file needs the
            // manifest mismatch named.
            if file.is_some() {
                gaps.push(gap(
                    section_for_file(name),
                    format!("{name} does not match manifest.json"),
                ));
            }
        }
    }
    (gaps, incoherent, false)
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn object(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

fn nonempty_string(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| !text.is_empty())
}

fn optional_string(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null)) || value.and_then(Value::as_str).is_some()
}

fn optional_nonempty_string(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null)) || nonempty_string(value)
}

fn string_array(value: Option<&Value>, allow_empty: bool) -> bool {
    value.and_then(Value::as_array).is_some_and(|items| {
        (allow_empty || !items.is_empty())
            && items
                .iter()
                .all(|item| item.as_str().is_some_and(|text| !text.is_empty()))
    })
}

fn optional_string_array(value: Option<&Value>) -> bool {
    value.is_none()
        || value
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().all(|item| item.as_str().is_some()))
}

fn finite_number(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_f64)
        .is_some_and(|number| number.is_finite())
}

fn optional_finite_number(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null)) || finite_number(value)
}

fn optional_nonnegative_number(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null))
        || value
            .and_then(Value::as_f64)
            .is_some_and(|number| number.is_finite() && number >= 0.0)
}

fn optional_bool(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null) | Some(Value::Bool(_)))
}

fn optional_u64(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null)) || value.and_then(Value::as_u64).is_some()
}

/// A leg is complete only when its file is present and every
/// record the classifier reads has the shape its producer writes,
/// with references to the other legs resolving. Anything less is
/// incomplete for that leg, however plausible the top-level
/// containers look, and records why: the file or marker at fault
/// and the import section that produces it. A leg whose
/// cross-references cannot even be checked because the blueprint
/// leg's TechType table is missing records no gap of its own;
/// the blueprint gap is the remedy to show first.
fn validate_evidence(
    metadata: Option<&Value>,
    identifiers: Option<&Value>,
    recipes: Option<&Value>,
    field_guide: Option<&Value>,
    planning: Option<&Value>,
    tech_info: Option<&Value>,
    parts: (
        crate::split_data::FieldGuideParts,
        crate::split_data::PlanningParts,
    ),
) -> (Legs, Vec<EvidenceGap>) {
    let (guide_parts, planning_parts) = parts;
    let mut legs = Legs::default();
    let mut gaps = Vec::new();
    let missing = |name: &str| {
        gap(
            section_for_file(name),
            format!("{name} is missing or unreadable"),
        )
    };
    let invalid = |name: &str| {
        gap(
            section_for_file(name),
            format!("{name} is incomplete or out of date"),
        )
    };

    let metadata_info = match metadata {
        None => {
            gaps.push(missing("metadata.json"));
            None
        }
        Some(metadata) => match validate_metadata(metadata) {
            Some(info) => Some(info),
            None => {
                gaps.push(invalid("metadata.json"));
                None
            }
        },
    };
    // The TechType table is read by every other leg's
    // cross-references, so planning structure is validated apart
    // from the databox marker that completes the blueprint leg.
    let (tech_ids, databox_context) = match planning {
        None => {
            if planning_parts.blueprint {
                gaps.push(invalid("blueprint-rules.json"));
            } else {
                gaps.push(missing("blueprint-rules.json"));
            }
            (None, false)
        }
        Some(planning) => {
            let (tech_ids, databox_context) = validate_planning(planning);
            if tech_ids.is_none() {
                gaps.push(invalid("blueprint-rules.json"));
            } else if !databox_context {
                gaps.push(gap(
                    section_for_file("blueprint-rules.json"),
                    "blueprint-rules.json has no databox_sites_present marker".into(),
                ));
            }
            (tech_ids, databox_context)
        }
    };
    legs.blueprint = planning_parts.blueprint && tech_ids.is_some() && databox_context;

    legs.placement = match (identifiers, &metadata_info, &tech_ids) {
        (None, _, _) => {
            gaps.push(missing("entity-identifiers.json"));
            false
        }
        (Some(identifiers), Some(metadata_info), Some(tech_ids)) => {
            let covered = metadata_info
                .techs
                .iter()
                .all(|tech| tech_ids.contains(tech));
            if !covered {
                gaps.push(gap(
                    section_for_file("blueprint-rules.json"),
                    "blueprint-rules.json tech_ids do not cover metadata.json".into(),
                ));
            }
            let valid = validate_identifiers(identifiers, &metadata_info.ids, tech_ids);
            if !valid {
                gaps.push(invalid("entity-identifiers.json"));
            }
            covered && valid
        }
        _ => false,
    };

    legs.recipes = match (recipes, &tech_ids) {
        (None, _) => {
            gaps.push(missing("recipes.json"));
            false
        }
        (Some(recipes), Some(tech_ids)) => {
            let valid = validate_recipes(recipes, tech_ids);
            if !valid {
                gaps.push(invalid("recipes.json"));
            }
            valid
        }
        _ => false,
    };

    for (present, name) in [
        (guide_parts.food, "food-rules.json"),
        (guide_parts.garden, "garden-rules.json"),
        (guide_parts.renewable, "renewable-rules.json"),
    ] {
        if !present {
            gaps.push(missing(name));
        }
    }
    legs.sourced = guide_parts.all()
        && match (field_guide, &tech_ids) {
            (Some(field_guide), Some(tech_ids)) => {
                let valid = validate_field_guide(field_guide, tech_ids);
                if !valid {
                    gaps.push(gap(
                        "Food/Water, Garden, Resource Renewal",
                        "food-rules.json, garden-rules.json and renewable-rules.json are incomplete or out of date"
                            .into(),
                    ));
                }
                valid
            }
            _ => false,
        };

    match tech_info {
        None => gaps.push(missing("tech-info.json")),
        Some(tech_info) => {
            legs.tech_info_shape = match (&metadata_info, &tech_ids) {
                (Some(metadata_info), Some(_)) => {
                    let valid = validate_tech_info_shape(tech_info, &metadata_info.ids);
                    if !valid {
                        gaps.push(invalid("tech-info.json"));
                    }
                    valid
                }
                _ => false,
            };
            legs.fragment = match (&metadata_info, &tech_ids) {
                (Some(metadata_info), Some(tech_ids)) => {
                    match validate_fragment_placements(tech_info, &metadata_info.ids, tech_ids) {
                        FragmentPlacements::Complete => true,
                        FragmentPlacements::MarkerMissing => {
                            gaps.push(gap(
                                section_for_file("tech-info.json"),
                                "tech-info.json has no fragment_placements marker".into(),
                            ));
                            false
                        }
                        FragmentPlacements::Incomplete => {
                            gaps.push(gap(
                                section_for_file("tech-info.json"),
                                "tech-info.json fragment_placements coverage is incomplete".into(),
                            ));
                            false
                        }
                    }
                }
                _ => false,
            };
        }
    }
    (legs, gaps)
}

struct MetadataInfo {
    ids: BTreeSet<String>,
    techs: BTreeSet<String>,
}

fn validate_metadata(value: &Value) -> Option<MetadataInfo> {
    let metadata = object(value)?;
    match metadata.get("game_id") {
        None => {}
        Some(Value::String(id)) if matches!(id.as_str(), "" | "subnautica" | "below-zero") => {}
        Some(_) => return None,
    }
    let width = metadata.get("width")?.as_u64()?;
    let height = metadata.get("height")?.as_u64()?;
    if width != height || !matches!(width, 1024 | 2048 | 4096) {
        return None;
    }
    if metadata.get("world_size").and_then(Value::as_f64) != Some(4096.0) {
        return None;
    }
    let origin = metadata.get("origin")?.as_array()?;
    if origin.len() != 3 || !origin.iter().all(|axis| finite_number(Some(axis))) {
        return None;
    }
    if !string_array(metadata.get("biomes"), false) || !string_array(metadata.get("sources"), false)
    {
        return None;
    }
    let slot_biomes = metadata.get("slot_biomes")?.as_object()?;
    if !slot_biomes
        .iter()
        .all(|(slot, biome)| slot.parse::<u64>().is_ok() && nonempty_string(Some(biome)))
    {
        return None;
    }
    let types = metadata.get("types")?.as_array()?;
    if types.is_empty() || types.len() > 200_000 {
        return None;
    }
    let mut ids = BTreeSet::new();
    let mut techs = BTreeSet::new();
    for entity in types {
        let entity = object(entity)?;
        let id = entity.get("id")?.as_str()?;
        if id.is_empty()
            || !ids.insert(id.to_owned())
            || !nonempty_string(entity.get("name"))
            || !nonempty_string(entity.get("prefab"))
        {
            return None;
        }
        let tech = entity.get("tech")?.as_str()?;
        if !tech.is_empty() {
            techs.insert(tech.to_owned());
        }
    }
    let candidates = metadata.get("candidates")?.as_object()?;
    let mut candidate_count = 0usize;
    for (biome, rows) in candidates {
        if biome.parse::<u64>().is_err() {
            return None;
        }
        for row in rows.as_array()? {
            let row = object(row)?;
            let entity = row.get("entity")?.as_u64()?;
            row.get("count")?.as_u64()?;
            let weight = row.get("weight")?.as_f64()?;
            let slot = row.get("slot")?.as_u64()?;
            // Count-zero candidates are kept by the producer as
            // empty-mass competitors in the spawn weighting; they
            // are coherent evidence, not malformation.
            if entity >= types.len() as u64 || !weight.is_finite() || weight <= 0.0 || slot >= 5 {
                return None;
            }
            candidate_count += 1;
        }
    }
    if candidate_count == 0 {
        return None;
    }
    Some(MetadataInfo { ids, techs })
}

fn validate_identifiers(
    value: &Value,
    metadata_ids: &BTreeSet<String>,
    tech_ids: &BTreeSet<String>,
) -> bool {
    let Some(identifiers) = object(value) else {
        return false;
    };
    // Item Properties merges extra `prefab_data` identities for
    // prefabs that are not map object types, so identifiers are a
    // superset of the metadata ids: every metadata id must be
    // present, and extras are only the merged prefab identities.
    // Exact matching rejected every such import, leaving evidence
    // permanently incomplete and nothing classified unused.
    if !metadata_ids.iter().all(|id| identifiers.contains_key(id))
        || identifiers.iter().any(|(id, identifier)| {
            !metadata_ids.contains(id) && identifier["source"].as_str() != Some("prefab_data")
        })
    {
        return false;
    }
    let mut resolved = 0usize;
    for (id, identifier) in identifiers {
        let Some(identifier) = object(identifier) else {
            return false;
        };
        match identifier.get("tech_name") {
            Some(Value::Null) => {}
            Some(Value::String(tech)) if tech_ids.contains(tech) => resolved += 1,
            _ => return false,
        }
        match identifier.get("tech_id") {
            Some(Value::Null) => {}
            Some(value)
                if value
                    .as_u64()
                    .is_some_and(|tech_id| (1..=u32::MAX as u64).contains(&tech_id)) => {}
            _ => return false,
        }
        if identifier
            .get("prefab_id")
            .is_some_and(|prefab_id| prefab_id.as_str() != Some(id.as_str()))
            || !optional_nonempty_string(identifier.get("source"))
        {
            return false;
        }
    }
    resolved > 0
}

/// Planning structure and, separately, the databox context
/// marker. The TechType table cross-checks the other legs even
/// when the marker is missing; only the blueprint leg needs it.
fn validate_planning(value: &Value) -> (Option<BTreeSet<String>>, bool) {
    let databox_context = value.get("databox_sites_present").and_then(Value::as_bool) == Some(true);
    (validate_planning_structure(value), databox_context)
}

fn validate_planning_structure(value: &Value) -> Option<BTreeSet<String>> {
    let planning = object(value)?;
    if planning.get("schema_version").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let tech_id_values = planning.get("tech_ids")?.as_object()?;
    if tech_id_values.is_empty() {
        return None;
    }
    let mut tech_ids = BTreeSet::new();
    let mut has_real_tech = false;
    for (tech, numeric_id) in tech_id_values {
        // The producer copies the whole TechType enum, including
        // None = 0 and any numeric aliases. Those are coherent; only
        // the name set is used for cross-reference checks.
        let numeric_id = numeric_id.as_u64()?;
        if tech.is_empty() || numeric_id > u32::MAX as u64 {
            return None;
        }
        has_real_tech |= numeric_id > 0 && tech != "None";
        tech_ids.insert(tech.clone());
    }
    if !has_real_tech {
        return None;
    }
    let names = planning.get("names")?.as_object()?;
    if names.is_empty()
        || !names
            .iter()
            .all(|(tech, name)| tech_ids.contains(tech) && name.as_str().is_some())
    {
        return None;
    }
    let defaults = planning.get("default_blueprints")?.as_array()?;
    if defaults.is_empty()
        || !defaults.iter().all(|tech| {
            tech.as_str()
                .is_some_and(|tech| tech != "None" && tech_ids.contains(tech))
        })
    {
        return None;
    }
    // Without overlay databox context, databox unlock routes may
    // be missing rather than absent; that marker completes the
    // blueprint leg in validate_planning, not this structure.
    let blueprints = planning.get("blueprints")?.as_object()?;
    if blueprints.is_empty() {
        return None;
    }
    for (tech, routes) in blueprints {
        if tech == "None" || !tech_ids.contains(tech) {
            return None;
        }
        let routes = routes.as_array()?;
        if routes.is_empty() || !routes.iter().all(|route| validate_route(route, &tech_ids)) {
            return None;
        }
    }
    Some(tech_ids)
}

fn validate_route(value: &Value, tech_ids: &BTreeSet<String>) -> bool {
    let Some(route) = object(value) else {
        return false;
    };
    if !matches!(
        route.get("kind").and_then(Value::as_str),
        Some("scan" | "location" | "analysis" | "compound" | "event")
    ) {
        return false;
    }
    match route.get("tech") {
        None | Some(Value::Null) => {}
        Some(Value::String(tech)) if tech.is_empty() || tech_ids.contains(tech) => {}
        Some(_) => return false,
    }
    for field in ["id", "name", "source", "encyclopedia", "unlock_story_goal"] {
        if !optional_string(route.get(field)) {
            return false;
        }
    }
    if !optional_string_array(route.get("story_goals")) {
        return false;
    }
    match route.get("requires") {
        None => {}
        Some(value) => {
            let Some(requires) = value.as_array() else {
                return false;
            };
            if !requires.iter().all(|tech| {
                tech.as_str()
                    .is_some_and(|tech| tech.is_empty() || tech_ids.contains(tech))
            }) {
                return false;
            }
        }
    }
    (matches!(route.get("mode"), None | Some(Value::Null))
        || route.get("mode").and_then(Value::as_i64).is_some())
        && optional_u64(route.get("count"))
        && optional_u64(route.get("min_fragments"))
        && optional_u64(route.get("max_fragments"))
        && optional_nonnegative_number(route.get("seconds"))
        && optional_bool(route.get("locked"))
        && optional_bool(route.get("is_fragment"))
        && optional_bool(route.get("destroy_after_scan"))
}

fn validate_recipes(value: &Value, tech_ids: &BTreeSet<String>) -> bool {
    let Some(recipes) = value.as_array() else {
        return false;
    };
    if recipes.is_empty() || recipes.len() > 200_000 {
        return false;
    }
    let mut by_id: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for recipe in recipes {
        let Some(recipe) = object(recipe) else {
            return false;
        };
        let Some(id) = recipe.get("id").and_then(Value::as_str) else {
            return false;
        };
        if id.is_empty()
            || by_id.contains_key(id)
            || !nonempty_string(recipe.get("name"))
            || !nonempty_string(recipe.get("category"))
            || !recipe
                .get("tech_type")
                .and_then(Value::as_str)
                .is_some_and(|tech| tech_ids.contains(tech))
            || !optional_bool(recipe.get("legacy"))
            || !optional_bool(recipe.get("blacklisted"))
            || !optional_nonempty_string(recipe.get("recipe_issue"))
            || !optional_string(recipe.get("icon"))
            || !optional_string_array(recipe.get("linked_items"))
            || !optional_string_array(recipe.get("linked_item_ids"))
            || !optional_string_array(recipe.get("menus"))
        {
            return false;
        }
        // The producer keeps a recipe whose authored output is
        // below 1, flagged with recipe_issue, rather than failing
        // the whole import; that flagged shape is coherent
        // evidence, an unflagged one is not.
        match recipe.get("output") {
            None => {}
            Some(output) if output.as_i64().is_some_and(|output| output > 0) => {}
            Some(output)
                if output.as_i64().is_some() && nonempty_string(recipe.get("recipe_issue")) => {}
            Some(_) => return false,
        }
        let Some(ingredients) = recipe.get("ingredients").and_then(Value::as_array) else {
            return false;
        };
        let mut ingredient_ids = Vec::new();
        for ingredient in ingredients {
            let Some(ingredient) = object(ingredient) else {
                return false;
            };
            let Some(item) = ingredient.get("item").and_then(Value::as_str) else {
                return false;
            };
            if item.is_empty()
                || ingredient
                    .get("quantity")
                    .and_then(Value::as_u64)
                    .is_none_or(|quantity| quantity == 0)
            {
                return false;
            }
            ingredient_ids.push(item);
        }
        by_id.insert(id, ingredient_ids);
    }
    if !by_id
        .values()
        .flatten()
        .all(|ingredient| by_id.contains_key(ingredient))
    {
        return false;
    }
    // Chains deeper than 128 are not a coherent import. Cycles
    // are: the shipped TechData contains a self-consuming recipe,
    // and the producer keeps cyclic recipes flagged with
    // recipe_issue instead of deleting them. The reachability
    // fixpoint handles a cycle without self-rescue (a routed seed
    // is still required), so a back edge is coherent evidence.
    // Rejecting it made every fresh import's evidence incomplete
    // and silently showed categorised cut recipes as current.
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Visiting,
        Done,
    }
    fn visit<'a>(
        id: &'a str,
        by_id: &BTreeMap<&'a str, Vec<&'a str>>,
        marks: &mut BTreeMap<&'a str, Mark>,
        depth: usize,
    ) -> bool {
        if depth > 128 {
            return false;
        }
        match marks.get(id) {
            Some(Mark::Done) => return true,
            // Back edge: a flagged cyclic recipe, coherent above.
            Some(Mark::Visiting) => return true,
            None => {}
        }
        marks.insert(id, Mark::Visiting);
        let within_depth = by_id[id]
            .iter()
            .all(|ingredient| visit(ingredient, by_id, marks, depth + 1));
        marks.insert(id, Mark::Done);
        within_depth
    }
    let mut marks = BTreeMap::new();
    by_id
        .keys()
        .copied()
        .all(|id| visit(id, &by_id, &mut marks, 0))
}

fn validate_field_guide(value: &Value, tech_ids: &BTreeSet<String>) -> bool {
    let Some(guide) = object(value) else {
        return false;
    };
    if guide.get("schema_version").and_then(Value::as_u64) != Some(1) {
        return false;
    }
    let (Some(foods), Some(resources)) = (
        guide.get("foods").and_then(Value::as_array),
        guide.get("resources").and_then(Value::as_array),
    ) else {
        return false;
    };
    if foods.is_empty() || resources.is_empty() {
        return false;
    }
    if guide
        .get("survival")
        .is_some_and(|survival| survival.as_object().is_none())
    {
        return false;
    }
    if let Some(coverage) = guide.get("coverage") {
        let Some(coverage) = coverage.as_object() else {
            return false;
        };
        for (field, expected) in [("foods", foods.len()), ("resources", resources.len())] {
            if coverage
                .get(field)
                .is_some_and(|count| count.as_u64() != Some(expected as u64))
            {
                return false;
            }
        }
        for field in ["resource_rules", "unknown_resources"] {
            if coverage.get(field).is_some_and(|count| {
                count
                    .as_u64()
                    .is_none_or(|count| count > resources.len() as u64)
            }) {
                return false;
            }
        }
    }
    let known_tech = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .is_some_and(|tech| tech_ids.contains(tech))
    };
    let optional_known_tech =
        |value: Option<&Value>| matches!(value, None | Some(Value::Null)) || known_tech(value);
    for food in foods {
        let Some(food) = object(food) else {
            return false;
        };
        if !known_tech(food.get("tech"))
            || !nonempty_string(food.get("name"))
            || !optional_known_tech(food.get("plant_tech"))
            || !optional_known_tech(food.get("map_tech"))
        {
            return false;
        }
        for field in [
            "food",
            "water",
            "stomach_volume",
            "decay_rate",
            "growth_seconds",
            "fruit_interval",
        ] {
            if !optional_finite_number(food.get(field)) {
                return false;
            }
        }
        // The producer emits these counts through its numeric
        // helper, so a whole count arrives as a JSON float
        // (8.0), not an integer.
        for field in ["harvest_count", "fruit_capacity"] {
            if !optional_nonnegative_number(food.get(field)) {
                return false;
            }
        }
        for field in ["decomposes", "land", "water_crop", "seedling"] {
            if !optional_bool(food.get(field)) {
                return false;
            }
        }
        if let Some(variants) = food.get("growth_variants")
            && !variants
                .as_array()
                .is_some_and(|variants| variants.iter().all(|value| finite_number(Some(value))))
        {
            return false;
        }
    }
    for resource in resources {
        let Some(resource) = object(resource) else {
            return false;
        };
        if !known_tech(resource.get("tech"))
            || !nonempty_string(resource.get("name"))
            || !nonempty_string(resource.get("category"))
            || !optional_string(resource.get("rule"))
            || !optional_string(resource.get("trigger"))
            || !optional_string_array(resource.get("source"))
            || resource
                .get("statistics")
                .is_some_and(|statistics| statistics.as_object().is_none())
        {
            return false;
        }
        for field in ["inputs", "outputs"] {
            let Some(links) = resource.get(field) else {
                continue;
            };
            let Some(links) = links.as_array() else {
                return false;
            };
            for link in links {
                let Some(link) = object(link) else {
                    return false;
                };
                if !known_tech(link.get("tech"))
                    || !nonempty_string(link.get("name"))
                    || !optional_finite_number(link.get("quantity"))
                    || !optional_finite_number(link.get("hardness"))
                {
                    return false;
                }
            }
        }
    }
    true
}

/// Tech-info record shape, apart from fragment placements: an
/// old import's by_entity/by_tech tables are this leg, and it
/// can be complete while the fragment marker is absent.
fn validate_tech_info_shape(value: &Value, metadata_ids: &BTreeSet<String>) -> bool {
    let Some(info) = object(value) else {
        return false;
    };
    let (Some(by_entity), Some(by_tech)) = (
        info.get("by_entity").and_then(Value::as_object),
        info.get("by_tech").and_then(Value::as_object),
    ) else {
        return false;
    };
    if by_entity.is_empty() || by_tech.is_empty() {
        return false;
    }
    if !by_entity.keys().all(|id| metadata_ids.contains(id)) {
        return false;
    }
    let scalar = |value: &Value| match value {
        Value::Null | Value::Bool(_) | Value::String(_) => true,
        Value::Number(number) => number.as_f64().is_some_and(|number| number.is_finite()),
        Value::Array(_) | Value::Object(_) => false,
    };
    // The producer's normalised Inspect sizes are the one
    // non-scalar shape it writes: item_size and container_size are
    // [width, height] in whole cells, and container_sizes is the
    // sorted distinct list of such pairs when a prefab family
    // carries several (so it always holds at least two). Rejecting
    // those shapes made every fresh import's evidence incomplete,
    // which silently disabled classification by absence and left
    // categorised cut recipes showing as current.
    let size_pair = |value: &Value| {
        value.as_array().is_some_and(|pair| {
            pair.len() == 2
                && pair
                    .iter()
                    .all(|axis| axis.as_u64().is_some_and(|axis| (1..=4096).contains(&axis)))
        })
    };
    let field_shape = |field: &str, value: &Value| match field {
        "item_size" | "container_size" => size_pair(value),
        "container_sizes" => value
            .as_array()
            .is_some_and(|sizes| sizes.len() >= 2 && sizes.iter().all(&size_pair)),
        _ => scalar(value),
    };
    by_entity.values().chain(by_tech.values()).all(|record| {
        record.as_object().is_some_and(|record| {
            record.iter().all(|(field, value)| {
                !field.is_empty()
                    && field_shape(field, value)
                    && (!matches!(field.as_str(), "Blueprint unlocked" | "Fragments to unlock")
                        || nonempty_string(Some(value)))
            })
        })
    }) && by_tech.keys().all(|tech| !tech.is_empty())
}

enum FragmentPlacements {
    Complete,
    /// No fragment_placements object at all: tech-info predates
    /// the marker, so rolled placement was never recorded.
    MarkerMissing,
    /// Marker present but coverage or records do not cover this
    /// metadata generation exactly.
    Incomplete,
}

/// Fragment placement coverage, like databox_sites_present in
/// planning evidence: without it, rolled placement may be
/// missing rather than absent, so scan-route and raw rows stay
/// visible until Item Properties and Filters is reimported. The
/// counts must cover this metadata generation exactly.
fn validate_fragment_placements(
    value: &Value,
    metadata_ids: &BTreeSet<String>,
    tech_ids: &BTreeSet<String>,
) -> FragmentPlacements {
    let Some(info) = object(value) else {
        return FragmentPlacements::Incomplete;
    };
    let Some(placements) = info.get("fragment_placements").and_then(Value::as_object) else {
        return FragmentPlacements::MarkerMissing;
    };
    if placements.get("coverage_complete").and_then(Value::as_bool) != Some(true)
        || placements.get("hosts_total").and_then(Value::as_u64) != Some(metadata_ids.len() as u64)
        || placements.get("hosts_scanned").and_then(Value::as_u64)
            != Some(metadata_ids.len() as u64)
        || placements.get("unscanned_count").and_then(Value::as_u64) != Some(0)
        || placements
            .get("parse_failures")
            .and_then(Value::as_array)
            .is_none_or(|failures| !failures.is_empty())
    {
        return FragmentPlacements::Incomplete;
    }
    let Some(records) = placements.get("records").and_then(Value::as_array) else {
        return FragmentPlacements::Incomplete;
    };
    let outcome = |value: &Value| {
        let Some(outcome) = value.as_object() else {
            return false;
        };
        matches!(outcome.get("tech"), Some(Value::Null))
            || outcome
                .get("tech")
                .and_then(Value::as_str)
                .is_some_and(|tech| tech_ids.contains(tech))
    };
    if records.iter().all(|record| {
        let Some(record) = record.as_object() else {
            return false;
        };
        record
            .get("host")
            .and_then(Value::as_str)
            .is_some_and(|host| metadata_ids.contains(host))
            && record
                .get("rolls")
                .and_then(Value::as_array)
                .is_some_and(|rolls| {
                    rolls.iter().all(|roll| {
                        outcome(roll)
                            && roll
                                .get("chance")
                                .and_then(Value::as_f64)
                                .is_some_and(|chance| chance.is_finite())
                    })
                })
            && match record.get("fallback") {
                Some(Value::Null) => true,
                Some(fallback) => outcome(fallback),
                None => false,
            }
    }) {
        FragmentPlacements::Complete
    } else {
        FragmentPlacements::Incomplete
    }
}

/// SHA-256 for manifest coherence. Atlas has no hashing dependency, and
/// the manifest already records these digests, so verify them directly
/// rather than trusting size and timestamps alone.
fn sha256_hex(bytes: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(bytes.len() + 72);
    padded.extend_from_slice(bytes);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.as_chunks::<64>().0 {
        let mut words = [0u32; 64];
        for (index, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
            words[index] = u32::from_be_bytes(*chunk);
        }
        for index in 16..64 {
            let s0 = words[index - 15].rotate_right(7)
                ^ words[index - 15].rotate_right(18)
                ^ (words[index - 15] >> 3);
            let s1 = words[index - 2].rotate_right(17)
                ^ words[index - 2].rotate_right(19)
                ^ (words[index - 2] >> 10);
            words[index] = words[index - 16]
                .wrapping_add(s0)
                .wrapping_add(words[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for index in 0..64 {
            let sum1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choose = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(sum1)
                .wrapping_add(choose)
                .wrapping_add(K[index])
                .wrapping_add(words[index]);
            let sum0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = sum0.wrapping_add(majority);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }
    state.iter().map(|word| format!("{word:08x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_values() -> [Value; 6] {
        let metadata = serde_json::json!({
            "game_id": "subnautica",
            "width": 1024,
            "height": 1024,
            "world_size": 4096.0,
            "origin": [0.0, 0.0, 0.0],
            "biomes": ["void"],
            "sources": ["fixture"],
            "slot_biomes": {"0": "void"},
            "types": [
                {"id": "placed", "name": "Placed Ore", "prefab": "PlacedOre.prefab", "tech": "PlacedOre"},
                {"id": "candidate", "name": "Candidate Ore", "prefab": "CandidateOre.prefab", "tech": "CandidateOre"}
            ],
            "candidates": {"0": [{"entity": 1, "count": 1, "weight": 1.0, "slot": 0}]}
        });
        let identifiers = serde_json::json!({
            "placed": {"tech_name": "PlacedOre", "tech_id": 1, "prefab_id": "placed", "source": "metadata"},
            "candidate": {"tech_name": "CandidateOre", "tech_id": 2, "prefab_id": "candidate", "source": "metadata"}
        });
        let recipes = serde_json::json!([
            {"id": "placed", "name": "Placed Ore", "tech_type": "PlacedOre", "category": "Raw materials", "legacy": false, "ingredients": []},
            {"id": "candidate", "name": "Candidate Ore", "tech_type": "CandidateOre", "category": "Raw materials", "legacy": false, "ingredients": []},
            {"id": "orphan", "name": "Orphan Ore", "tech_type": "OrphanOre", "category": "Raw materials", "legacy": false, "ingredients": []},
            {"id": "legacy_use", "name": "Legacy Thing", "tech_type": "LegacyThing", "category": "Tools", "legacy": true,
             "ingredients": [{"item": "orphan", "quantity": 1}]},
            {"id": "dropped", "name": "Dropped Ore", "tech_type": "DroppedOre", "category": "Raw materials", "legacy": false, "ingredients": []},
            {"id": "current_use", "name": "Current Thing", "tech_type": "CurrentThing", "category": "Tools", "legacy": false,
             "ingredients": [{"item": "dropped", "quantity": 1}]},
            {"id": "crafted", "name": "Crafted Ore", "tech_type": "CraftedOre", "category": "Materials", "legacy": false,
             "ingredients": [{"item": "placed", "quantity": 1}]},
            {"id": "sourced", "name": "Sourced Ore", "tech_type": "SourcedOre", "category": "Raw materials", "legacy": false, "ingredients": []},
            {"id": "fragment", "name": "Fragment Ore", "tech_type": "FragmentOre", "category": "Raw materials", "legacy": false, "ingredients": []},
            {"id": "listed", "name": "Listed Ore", "tech_type": "ListedOre", "category": "Raw materials", "legacy": false, "ingredients": []}
        ]);
        let field_guide = serde_json::json!({
            "schema_version": 1,
            "foods": [
                {"tech": "PlacedOre", "name": "Placed Ore", "food": 1.0, "water": 1.0,
                 "plant_tech": null, "map_tech": "PlacedOre", "growth_seconds": 10.0,
                 "harvest_count": 1, "fruit_capacity": 8.0}
            ],
            "resources": [
                {"tech": "OrphanOre", "name": "Orphan Ore", "category": "unknown", "source": []},
                {"tech": "SourcedOre", "name": "Sourced Ore", "category": "regrow", "source": ["FruitPlant"]}
            ],
            "survival": {"food_per_second": 0.04, "water_per_second": 0.06, "decay_floor": -25.0},
            "coverage": {"foods": 1, "resources": 2, "resource_rules": 1, "unknown_resources": 1}
        });
        let planning = serde_json::json!({
            "schema_version": 1,
            "tech_ids": {
                "None": 0, "PlacedOre": 1, "PlacedOreAlias": 1, "CandidateOre": 2,
                "OrphanOre": 3, "LegacyThing": 4,
                "DroppedOre": 5, "CurrentThing": 6, "CraftedOre": 7, "SourcedOre": 8,
                "FragmentOre": 9, "ListedOre": 10, "FruitPlant": 11
            },
            "names": {
                "None": "", "PlacedOre": "Placed Ore", "CandidateOre": "Candidate Ore",
                "OrphanOre": "Orphan Ore", "LegacyThing": "Legacy Thing",
                "DroppedOre": "Dropped Ore", "CurrentThing": "Current Thing",
                "CraftedOre": "Crafted Ore", "SourcedOre": "Sourced Ore",
                "FragmentOre": "Fragment Ore", "ListedOre": "Listed Ore",
                "FruitPlant": "Fruit Plant"
            },
            "default_blueprints": ["PlacedOre", "PlacedOre"],
            "databox_sites_present": true,
            "blueprints": {
                "CurrentThing": [{"kind": "event", "id": "Goal", "mode": 1}],
                "ListedOre": [{"kind": "event", "id": "ListingGoal", "mode": 0}]
            }
        });
        let tech_info = serde_json::json!({
            "by_entity": {"placed": {"Harvest method": "Pick"}},
            "by_tech": {
                "FragmentOre": {"Fragments to unlock": "2", "Blueprint unlocked": "Thing"}
            },
            "fragment_placements": {
                "coverage_complete": true,
                "hosts_total": 2,
                "hosts_scanned": 2,
                "unscanned_count": 0,
                "unscanned_hosts": [],
                "parse_failures": [],
                "records": [
                    {"host": "placed",
                     "rolls": [{"tech": "FragmentOre", "tech_id": 9, "chance": 0.5}],
                     "fallback": null}
                ]
            }
        });
        [
            metadata,
            identifiers,
            recipes,
            field_guide,
            planning,
            tech_info,
        ]
    }

    fn evidence_from(values: &[Value; 6]) -> Evidence {
        Evidence::from_values(
            Some(&values[0]),
            Some(&values[1]),
            Some(&values[2]),
            Some(&values[3]),
            Some(&values[4]),
            Some(&values[5]),
        )
    }

    fn evidence() -> Evidence {
        evidence_from(&valid_values())
    }

    #[test]
    fn resource_graph_requires_positive_route_evidence() {
        let evidence = evidence();
        assert!(evidence.complete);
        assert!(evidence.resource_is_unobtainable("OrphanOre"));
        assert!(evidence.tech_is_unused("OrphanOre"));
        assert!(evidence.recipe_is_unused("OrphanOre", false, false));
        for tech in [
            "PlacedOre",
            "CandidateOre",
            "DroppedOre",
            "CraftedOre",
            "SourcedOre",
            "FragmentOre",
        ] {
            assert!(!evidence.resource_is_unobtainable(tech), "{tech}");
        }
        for tech in [
            "PlacedOre",
            "CandidateOre",
            "DroppedOre",
            "SourcedOre",
            "FragmentOre",
        ] {
            assert!(!evidence.tech_is_unused(tech), "{tech}");
        }
        // CraftedOre's own recipe is a positive resource route,
        // but with no route besides that recipe the TechType
        // itself is unused, matching its Crafting row.
        assert!(evidence.tech_is_unused("CraftedOre"));
        assert!(evidence.tech_is_unused("LegacyThing"));
        assert!(evidence.recipe_is_unused("LegacyThing", true, true));
        // A categorised recipe with no route besides itself is
        // unused even though the extractor did not flag it legacy;
        // a blueprint route (CurrentThing) or ingredient use in a
        // current recipe (DroppedOre) rescues a row.
        assert!(evidence.recipe_is_unused("CraftedOre", false, true));
        assert!(!evidence.recipe_is_unused("CurrentThing", false, true));
        assert!(!evidence.recipe_is_unused("DroppedOre", false, false));
    }

    #[test]
    fn mode_zero_pda_listing_is_not_a_blueprint_route() {
        let evidence = evidence();
        assert!(evidence.resource_is_unobtainable("ListedOre"));
        assert!(evidence.tech_is_unused("ListedOre"));
        assert!(!evidence.resource_is_unobtainable("CurrentThing"));
    }

    #[test]
    fn world_placement_alone_does_not_rescue_a_crafted_recipe() {
        // The finished object placed as decoration is not proof the
        // recipe is offered. The same placement is still a route for
        // a raw row, and ingredient use still rescues a crafted row.
        let evidence = Evidence::complete_for_test(&["DecorThing", "RawThing"], &[], &[], &[]);
        assert!(evidence.recipe_is_unused("DecorThing", false, true));
        assert!(!evidence.recipe_is_unused("RawThing", false, false));
        let used = Evidence::complete_for_test(&["DecorThing"], &["DecorThing"], &[], &[]);
        assert!(!used.recipe_is_unused("DecorThing", false, true));
    }

    #[test]
    fn blueprint_route_counts_only_when_its_target_is_reachable() {
        // CraftedOre has no route besides its own recipe in the base
        // fixture. A fragment scan record whose fragment is placed
        // nowhere, with no encyclopedia entry, does not rescue it;
        // the same route with a placed target or an encyclopedia
        // entry does. Compound prerequisites must all be reachable,
        // and an imported databox location is placement evidence.
        let mut values = valid_values();
        // Cut rows asserted below need recipe records in the
        // fixture: tech/material classification never classifies a
        // TechType with no recipe record at all.
        for (id, tech, category, legacy, ingredient) in [
            ("transfuser", "Transfuser", "Tools", false, Some("placed")),
            (
                "hull_reinforcement_module",
                "HullReinforcementModule",
                "Crafted items",
                true,
                Some("placed"),
            ),
            ("reefback_dna", "ReefbackDNA", "Raw materials", false, None),
            (
                "reefback_shell",
                "ReefbackShell",
                "Raw materials",
                false,
                None,
            ),
        ] {
            values[2].as_array_mut().unwrap().push(serde_json::json!({
                "id": id, "name": tech, "tech_type": tech,
                "category": category, "legacy": legacy,
                "ingredients": ingredient.map_or_else(
                    || serde_json::json!([]),
                    |item| serde_json::json!([{"item": item, "quantity": 1}]),
                ),
            }));
            values[4]["tech_ids"][tech] = serde_json::json!(50);
            values[4]["names"][tech] = serde_json::json!(tech);
        }
        values[4]["tech_ids"]["CraftedOreFragment"] = serde_json::json!(12);
        values[4]["names"]["CraftedOreFragment"] = serde_json::json!("Crafted Ore fragment");
        values[4]["blueprints"]["CraftedOre"] = serde_json::json!([
            {"kind": "scan", "tech": "CraftedOreFragment", "is_fragment": true}
        ]);
        let evidence = evidence_from(&values);
        assert!(evidence.complete);
        // Complete marker and legs: no reimport badge, and the
        // four cut rows that stay visible on incomplete evidence
        // (scan-route crafted, legacy crafted, and the raw
        // materials only they consume) all hide. No name rules:
        // each hides by its route shape alone.
        assert!(evidence.reimport_notice().is_none());
        for (tech, legacy, has_ingredients) in [
            ("Transfuser", false, true),
            ("HullReinforcementModule", true, true),
            ("ReefbackDNA", false, false),
            ("ReefbackShell", false, false),
        ] {
            assert!(
                evidence.recipe_is_unused(tech, legacy, has_ingredients),
                "{tech}"
            );
            assert!(
                evidence.recipe_groups_as_legacy(tech, legacy, has_ingredients),
                "{tech}"
            );
            assert!(evidence.tech_is_unused(tech), "{tech}");
            assert!(evidence.material_is_unused(tech), "{tech}");
        }
        assert!(evidence.recipe_is_unused("CraftedOre", false, true));

        let mut placed = values.clone();
        placed[4]["blueprints"]["CraftedOre"] = serde_json::json!([
            {"kind": "scan", "tech": "PlacedOre", "is_fragment": true}
        ]);
        assert!(!evidence_from(&placed).recipe_is_unused("CraftedOre", false, true));

        let mut listed = values.clone();
        listed[4]["blueprints"]["CraftedOre"] = serde_json::json!([
            {"kind": "scan", "tech": "CraftedOreFragment", "is_fragment": true,
             "encyclopedia": "CraftedOre"}
        ]);
        assert!(!evidence_from(&listed).recipe_is_unused("CraftedOre", false, true));

        let mut compound = values.clone();
        compound[4]["blueprints"]["CraftedOre"] = serde_json::json!([
            {"kind": "compound", "requires": ["CurrentThing", "ListedOre"]}
        ]);
        assert!(evidence_from(&compound).recipe_is_unused("CraftedOre", false, true));
        compound[4]["blueprints"]["CraftedOre"] = serde_json::json!([
            {"kind": "compound", "requires": ["CurrentThing"]}
        ]);
        assert!(!evidence_from(&compound).recipe_is_unused("CraftedOre", false, true));

        let mut databox = values;
        databox[4]["blueprints"]["CraftedOre"] = serde_json::json!([
            {"kind": "location", "source": "databox", "id": "site-1"}
        ]);
        assert!(!evidence_from(&databox).recipe_is_unused("CraftedOre", false, true));
    }

    #[test]
    fn winnable_fragment_rolls_are_placement_and_shadowed_rolls_are_not() {
        // Sequential TechFragment semantics: a positive-chance
        // roll routes its TechType, an earlier always-winning
        // roll (including an unknown outcome) shadows later
        // rolls and the fallback, a zero chance routes nothing,
        // and the fallback routes only when every roll can fail.
        let mut values = valid_values();
        for (tech, id) in [
            ("RolledOre", 20),
            ("ShadowedOre", 21),
            ("ZeroOre", 22),
            ("FallbackOre", 23),
            ("BlockedFallbackOre", 24),
            ("CutFragment", 25),
        ] {
            values[4]["tech_ids"][tech] = serde_json::json!(id);
            values[4]["names"][tech] = serde_json::json!(tech);
            values[2].as_array_mut().unwrap().push(serde_json::json!({
                "id": tech.to_lowercase(), "name": tech, "tech_type": tech,
                "category": "Raw materials", "legacy": false, "ingredients": []
            }));
        }
        // A scanner record alone no longer routes a fragment
        // TechType: cut fragments keep theirs.
        values[5]["by_tech"]["CutFragment"] = serde_json::json!({"Fragments to unlock": "2"});
        values[5]["fragment_placements"]["records"] = serde_json::json!([
            {"host": "placed",
             "rolls": [{"tech": "RolledOre", "tech_id": 20, "chance": 0.5}],
             "fallback": {"tech": "FallbackOre", "tech_id": 23}},
            {"host": "candidate",
             "rolls": [
                 {"tech": null, "tech_id": 0, "chance": 1.0},
                 {"tech": "ShadowedOre", "tech_id": 21, "chance": 0.5},
                 {"tech": "ZeroOre", "tech_id": 22, "chance": 0.0}
             ],
             "fallback": {"tech": "BlockedFallbackOre", "tech_id": 24}}
        ]);
        let evidence = evidence_from(&values);
        assert!(evidence.complete);
        assert!(!evidence.resource_is_unobtainable("RolledOre"));
        assert!(!evidence.resource_is_unobtainable("FallbackOre"));
        for tech in [
            "ShadowedOre",
            "ZeroOre",
            "BlockedFallbackOre",
            "CutFragment",
        ] {
            assert!(evidence.resource_is_unobtainable(tech), "{tech}");
            assert!(evidence.material_is_unused(tech), "{tech}");
        }

        // A prefab identity alone is not placement for a scan
        // target either: the same fragment route that a rolled
        // record rescues stays unreachable on identity alone.
        let mut scan = values.clone();
        scan[4]["blueprints"]["CraftedOre"] = serde_json::json!([
            {"kind": "scan", "tech": "CutFragment", "is_fragment": true}
        ]);
        scan[1]["cut-fragment-prefab"] = serde_json::json!({
            "tech_name": "CutFragment", "tech_id": 25,
            "prefab_id": "cut-fragment-prefab", "source": "prefab_data"
        });
        let evidence = evidence_from(&scan);
        assert!(evidence.complete);
        assert!(evidence.recipe_is_unused("CraftedOre", false, true));
        scan[5]["fragment_placements"]["records"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "host": "placed",
                "rolls": [{"tech": "CutFragment", "tech_id": 25, "chance": 0.25}],
                "fallback": null
            }));
        assert!(!evidence_from(&scan).recipe_is_unused("CraftedOre", false, true));
    }

    #[test]
    fn missing_fragment_coverage_hides_only_no_blueprint_crafted_rows() {
        // An old import has no fragment_placements marker; an
        // incomplete-coverage import has one saying so. Both are
        // incomplete evidence naming Item Properties and Filters
        // for reimport. Raw rows stay visible, because a fragment
        // roll could place them. Crafted rows with no blueprint
        // record at all still hide: completing the fragment leg
        // cannot rescue a row with no unlock route, no source
        // and no routed user.
        for (mutate, detail) in [
            (
                (|values: &mut [Value; 6]| {
                    values[5]
                        .as_object_mut()
                        .unwrap()
                        .remove("fragment_placements");
                }) as fn(&mut [Value; 6]),
                "tech-info.json has no fragment_placements marker",
            ),
            (
                |values: &mut [Value; 6]| {
                    values[5]["fragment_placements"]["coverage_complete"] =
                        serde_json::json!(false);
                },
                "tech-info.json fragment_placements coverage is incomplete",
            ),
            (
                |values: &mut [Value; 6]| {
                    values[5]["fragment_placements"]["hosts_scanned"] = serde_json::json!(1);
                },
                "tech-info.json fragment_placements coverage is incomplete",
            ),
            (
                |values: &mut [Value; 6]| {
                    values[5]["fragment_placements"]["records"][0]["host"] =
                        serde_json::json!("other-game-host");
                },
                "tech-info.json fragment_placements coverage is incomplete",
            ),
        ] {
            let mut values = valid_values();
            mutate(&mut values);
            let evidence = evidence_from(&values);
            assert!(!evidence.complete);
            assert_eq!(
                evidence.gaps,
                [EvidenceGap {
                    section: "Item Properties and Filters".into(),
                    detail: detail.into(),
                }]
            );
            let notice = evidence.reimport_notice().unwrap();
            assert!(
                notice
                    .contains("Reimport Map Features → Map Objects (Item Properties and Filters)."),
                "{notice}"
            );
            assert!(notice.contains(detail), "{notice}");
            assert!(!evidence.resource_is_unobtainable("OrphanOre"));
            assert!(!evidence.recipe_is_unused("OrphanOre", false, false));
            assert!(evidence.recipe_is_unused("CraftedOre", false, true));
            assert!(evidence.tech_is_unused("CraftedOre"));
            assert!(evidence.material_is_unused("CraftedOre"));
            assert!(evidence.recipe_is_unused("LegacyThing", true, true));
            assert!(evidence.tech_is_unused("LegacyThing"));
            // Routed and sourced rows are untouched.
            assert!(!evidence.recipe_is_unused("CurrentThing", false, true));
            assert!(!evidence.recipe_is_unused("SourcedOre", false, false));
        }
        // Complete evidence carries no notice.
        assert!(evidence().reimport_notice().is_none());
    }

    #[test]
    fn old_shape_tech_info_keeps_scan_default_sourced_and_potentially_used_rows() {
        // Old-shape tech-info fixture: by_entity/by_tech present,
        // no fragment_placements marker. Only the crafted row
        // with no blueprint record, no default, no source and no
        // potential routed use hides.
        let mut values = valid_values();
        // Scan-route crafted row and a crafted ingredient only it
        // uses: fragment evidence could place the scan target,
        // routing both.
        for (tech, id) in [
            ("ScanThing", 20),
            ("ScanIngredient", 21),
            ("ScanFragment", 22),
        ] {
            values[4]["tech_ids"][tech] = serde_json::json!(id);
            values[4]["names"][tech] = serde_json::json!(tech);
        }
        values[2].as_array_mut().unwrap().extend([
            serde_json::json!({"id": "scan_ingredient", "name": "Scan Ingredient",
                "tech_type": "ScanIngredient", "category": "Materials", "legacy": false,
                "ingredients": [{"item": "placed", "quantity": 1}]}),
            serde_json::json!({"id": "scan_thing", "name": "Scan Thing",
                "tech_type": "ScanThing", "category": "Tools", "legacy": false,
                "ingredients": [{"item": "scan_ingredient", "quantity": 1}]}),
        ]);
        values[4]["blueprints"]["ScanThing"] = serde_json::json!([
            {"kind": "scan", "tech": "ScanFragment", "is_fragment": true}
        ]);
        // Default-blueprint and sourced crafted rows.
        values[4]["default_blueprints"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!("CraftedOre"));
        let mut old_shape = values.clone();
        old_shape[5]
            .as_object_mut()
            .unwrap()
            .remove("fragment_placements");
        let evidence = evidence_from(&old_shape);
        assert!(!evidence.complete);
        assert!(!evidence.recipe_is_unused("ScanThing", false, true));
        assert!(!evidence.tech_is_unused("ScanThing"));
        assert!(!evidence.recipe_is_unused("ScanIngredient", false, true));
        assert!(!evidence.tech_is_unused("ScanIngredient"));
        assert!(!evidence.material_is_unused("ScanIngredient"));
        // Default blueprint rescues the otherwise-unrouted row.
        assert!(!evidence.recipe_is_unused("CraftedOre", false, true));
        // With the marker restored and the fragment placed
        // nowhere, both scan rows classify unused.
        let evidence = evidence_from(&values);
        assert!(evidence.complete);
        assert!(evidence.recipe_is_unused("ScanThing", false, true));
        assert!(evidence.recipe_is_unused("ScanIngredient", false, true));

        // A sourced crafted row stays even with no blueprint
        // record: drop the default again and source CraftedOre.
        let mut sourced = old_shape;
        sourced[4]["default_blueprints"] = serde_json::json!(["PlacedOre"]);
        sourced[3]["resources"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "tech": "CraftedOre", "name": "Crafted Ore",
                "category": "regrow", "source": ["FruitPlant"]
            }));
        sourced[3]["coverage"]["resources"] = serde_json::json!(3);
        sourced[3]["coverage"]["resource_rules"] = serde_json::json!(2);
        let evidence = evidence_from(&sourced);
        assert!(!evidence.complete);
        assert!(!evidence.recipe_is_unused("CraftedOre", false, true));
        assert!(!evidence.tech_is_unused("CraftedOre"));
    }

    #[test]
    fn incomplete_legs_name_their_import_sections() {
        // Missing databox marker: blueprint leg incomplete, so
        // even a no-record crafted row stays visible, and the
        // gap names Blueprints and the marker.
        let mut values = valid_values();
        values[4]["databox_sites_present"] = serde_json::json!(false);
        let evidence = evidence_from(&values);
        assert!(!evidence.complete);
        assert_eq!(
            evidence.gaps,
            [EvidenceGap {
                section: "Blueprints".into(),
                detail: "blueprint-rules.json has no databox_sites_present marker".into(),
            }]
        );
        assert!(!evidence.recipe_is_unused("CraftedOre", false, true));

        // Missing field-guide part: sourced leg incomplete, gap
        // names that part's section, crafted rows stay visible.
        let values = valid_values();
        let evidence = Evidence::from_values_complete(
            Some(&values[0]),
            Some(&values[1]),
            Some(&values[2]),
            Some(&values[3]),
            Some(&values[4]),
            Some(&values[5]),
            (
                crate::split_data::FieldGuideParts {
                    food: true,
                    garden: true,
                    renewable: false,
                },
                crate::split_data::PlanningParts {
                    blueprint: true,
                    ..Default::default()
                },
            ),
        );
        assert!(!evidence.complete);
        assert_eq!(
            evidence.gaps,
            [EvidenceGap {
                section: "Resource Renewal".into(),
                detail: "renewable-rules.json is missing or unreadable".into(),
            }]
        );
        assert!(!evidence.recipe_is_unused("CraftedOre", false, true));
        assert!(
            evidence
                .reimport_notice()
                .unwrap()
                .contains("Reimport Tools (Resource Renewal).")
        );
    }

    #[test]
    fn constructor_stages_are_routed_through_the_platform() {
        // A staged piece with no route of its own shows when another
        // current Constructor recipe is reachable, and hides when no
        // Constructor recipe is. A non-Constructor row with no route
        // stays unused either way.
        let mut values = valid_values();
        for (tech, id) in [("PlatformThing", 12), ("StageThing", 13)] {
            values[4]["tech_ids"][tech] = serde_json::json!(id);
            values[4]["names"][tech] = serde_json::json!(tech);
            values[2].as_array_mut().unwrap().push(serde_json::json!({
                "id": tech.to_lowercase(), "name": tech, "tech_type": tech,
                "category": "Constructor", "legacy": false,
                "ingredients": [{"item": "placed", "quantity": 1}]
            }));
        }
        values[4]["blueprints"]["PlatformThing"] = serde_json::json!([
            {"kind": "event", "id": "Goal", "mode": 1}
        ]);
        let evidence = evidence_from(&values);
        assert!(evidence.complete);
        assert!(!evidence.recipe_is_unused("PlatformThing", false, true));
        assert!(!evidence.recipe_is_unused("StageThing", false, true));
        assert!(evidence.recipe_is_unused("CraftedOre", false, true));

        values[4]["blueprints"]
            .as_object_mut()
            .unwrap()
            .remove("PlatformThing");
        let evidence = evidence_from(&values);
        assert!(evidence.complete);
        assert!(evidence.recipe_is_unused("StageThing", false, true));
    }

    #[test]
    fn crafting_menu_listing_alone_does_not_route_a_station_upgrade() {
        // A station upgrade listed in a crafting menu but with no
        // unlock route stays unused: the game only offers a menu
        // node once its blueprint is known, and cut upgrades can
        // stay listed after their databox route is removed. A
        // databox location route is the unlock evidence that
        // routes it. Planning without databox context is
        // incomplete evidence and hides nothing.
        let mut values = valid_values();
        values[2]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|recipe| recipe["tech_type"] == "CraftedOre")
            .unwrap()["menus"] = serde_json::json!(["Workbench"]);
        let evidence = evidence_from(&values);
        assert!(evidence.complete);
        assert!(evidence.recipe_is_unused("CraftedOre", false, true));

        let mut databox = values.clone();
        databox[4]["blueprints"]["CraftedOre"] = serde_json::json!([
            {"kind": "location", "source": "databox", "id": "box"}
        ]);
        assert!(!evidence_from(&databox).recipe_is_unused("CraftedOre", false, true));

        let mut no_context = values;
        no_context[4]["databox_sites_present"] = serde_json::json!(false);
        let evidence = evidence_from(&no_context);
        assert!(!evidence.complete);
        assert!(!evidence.recipe_is_unused("CraftedOre", false, true));
    }

    #[test]
    fn empty_or_nested_malformed_evidence_is_incomplete() {
        let empty = [
            serde_json::json!({"types": [], "candidates": {}}),
            serde_json::json!({}),
            serde_json::json!([]),
            serde_json::json!({"schema_version": 1, "resources": [], "foods": []}),
            serde_json::json!({
                "schema_version": 1, "tech_ids": {}, "names": {},
                "blueprints": {}, "default_blueprints": []
            }),
            serde_json::json!({"by_entity": {}, "by_tech": {}}),
        ];
        let evidence = evidence_from(&empty);
        assert!(!evidence.complete);
        assert!(!evidence.resource_is_unobtainable("OrphanOre"));
        assert!(!evidence.tech_is_unused("LegacyThing"));
        assert!(!evidence.recipe_is_unused("LegacyThing", true, true));

        // Per leg: malformation in a leg the crafted-row proof
        // reads (recipes, field guide, blueprints) keeps crafted
        // rows visible; malformation only in placement or
        // tech-info shape does not, because that proof never
        // reads those legs. Raw rows stay visible either way.
        type Mutation = (fn(&mut [Value; 6]), bool);
        let mutations: Vec<Mutation> = vec![
            (
                |values| values[0]["types"][0]["tech"] = serde_json::json!(7),
                true,
            ),
            (
                |values| values[0]["candidates"]["0"][0]["entity"] = serde_json::json!(99),
                true,
            ),
            (
                |values| values[1]["placed"]["tech_name"] = serde_json::json!(["PlacedOre"]),
                true,
            ),
            (
                |values| values[2][0]["ingredients"] = serde_json::json!([{"item": "placed"}]),
                false,
            ),
            (
                |values| values[2][0]["legacy"] = serde_json::json!("false"),
                false,
            ),
            (
                |values| values[3]["foods"][0]["tech"] = serde_json::json!(null),
                false,
            ),
            (
                |values| values[3]["coverage"]["foods"] = serde_json::json!(99),
                false,
            ),
            (
                |values| {
                    values[4]["blueprints"]["CurrentThing"][0]["kind"] = serde_json::json!("future")
                },
                false,
            ),
            (
                |values| values[4]["schema_version"] = serde_json::json!(2),
                false,
            ),
            (
                |values| values[5]["by_tech"]["FragmentOre"] = serde_json::json!(["nested"]),
                true,
            ),
        ];
        for (mutate, crafted_hides) in mutations {
            let mut values = valid_values();
            mutate(&mut values);
            let evidence = evidence_from(&values);
            assert!(!evidence.complete);
            assert!(!evidence.gaps.is_empty());
            assert!(!evidence.resource_is_unobtainable("OrphanOre"));
            assert_eq!(evidence.tech_is_unused("LegacyThing"), crafted_hides);
            assert_eq!(
                evidence.recipe_is_unused("CraftedOre", false, true),
                crafted_hides
            );
        }
    }

    #[test]
    fn stale_cross_references_are_incomplete() {
        // Same per-leg rule as malformation: a stale reference in
        // a leg the crafted-row proof reads keeps crafted rows
        // visible; one only in placement or tech-info shape does
        // not. Raw rows stay visible either way.
        type Mutation = (fn(&mut [Value; 6]), bool);
        let mutations: Vec<Mutation> = vec![
            (
                |values| {
                    values[1].as_object_mut().unwrap().remove("candidate");
                },
                true,
            ),
            (
                |values| values[1]["placed"]["tech_name"] = serde_json::json!("OtherGameTech"),
                true,
            ),
            (
                |values| values[2][5]["ingredients"][0]["item"] = serde_json::json!("missing"),
                false,
            ),
            (
                |values| values[2][0]["tech_type"] = serde_json::json!("OtherGameTech"),
                false,
            ),
            (
                |values| values[3]["resources"][0]["tech"] = serde_json::json!("OtherGameTech"),
                false,
            ),
            (
                |values| {
                    values[4]["blueprints"]["OtherGameTech"] =
                        serde_json::json!([{"kind": "scan", "tech": "PlacedOre"}]);
                },
                false,
            ),
            (
                |values| {
                    values[5]["by_entity"]["other-game-entity"] =
                        serde_json::json!({"Harvest method": "Pick"});
                },
                true,
            ),
        ];
        for (mutate, crafted_hides) in mutations {
            let mut values = valid_values();
            mutate(&mut values);
            let evidence = evidence_from(&values);
            assert!(!evidence.complete);
            assert!(!evidence.gaps.is_empty());
            assert!(!evidence.resource_is_unobtainable("OrphanOre"));
            assert_eq!(evidence.tech_is_unused("LegacyThing"), crafted_hides);
            assert_eq!(
                evidence.recipe_is_unused("CraftedOre", false, true),
                crafted_hides
            );
        }
    }

    #[test]
    fn legacy_flag_does_not_override_food_route_evidence() {
        // Below Zero shape: cooked and cured transformations of a
        // placed raw fish, marked legacy by an older import, but with
        // field-guide food records proving they are current items.
        let metadata = serde_json::json!({
            "game_id": "below-zero",
            "width": 1024, "height": 1024, "world_size": 4096.0,
            "origin": [0.0, 0.0, 0.0], "biomes": ["void"],
            "sources": ["fixture"], "slot_biomes": {"0": "void"},
            "types": [
                {"id": "raw-fish", "name": "Raw Fish", "prefab": "RawFish.prefab", "tech": "RawFish"}
            ],
            "candidates": {"0": [{"entity": 0, "count": 1, "weight": 1.0, "slot": 0}]}
        });
        let identifiers = serde_json::json!({
            "raw-fish": {"tech_name": "RawFish", "tech_id": 1, "prefab_id": "raw-fish", "source": "metadata"}
        });
        let recipes = serde_json::json!([
            {"id": "raw_fish", "name": "Raw Fish", "tech_type": "RawFish", "category": "Raw materials", "legacy": false, "ingredients": []},
            {"id": "salt", "name": "Salt", "tech_type": "Salt", "category": "Raw materials", "legacy": false, "ingredients": []},
            {"id": "cooked_fish", "name": "Cooked Fish", "tech_type": "CookedFish", "category": "Cooked Food", "legacy": true,
             "ingredients": [{"item": "raw_fish", "quantity": 1}]},
            {"id": "cured_fish", "name": "Cured Fish", "tech_type": "CuredFish", "category": "Cured Food", "legacy": true,
             "ingredients": [{"item": "raw_fish", "quantity": 1},
                             {"item": "salt", "quantity": 1}]},
            {"id": "old_thing", "name": "Old Thing", "tech_type": "OldThing", "category": "Tools", "legacy": true,
             "ingredients": [{"item": "raw_fish", "quantity": 1}]}
        ]);
        let field_guide = serde_json::json!({
            "schema_version": 1,
            "resources": [
                {"tech": "RawFish", "name": "Raw Fish", "category": "unknown", "source": []}
            ],
            "foods": [
                {"tech": "RawFish", "name": "Raw Fish", "plant_tech": null, "map_tech": "RawFish"},
                {"tech": "CookedFish", "name": "Cooked Fish", "plant_tech": null, "map_tech": "RawFish"},
                {"tech": "CuredFish", "name": "Cured Fish", "plant_tech": null, "map_tech": "RawFish"}
            ],
            "coverage": {"foods": 3, "resources": 1}
        });
        let planning = serde_json::json!({
            "schema_version": 1,
            "tech_ids": {"RawFish": 1, "Salt": 2, "CookedFish": 3, "CuredFish": 4, "OldThing": 5},
            "names": {
                "RawFish": "Raw Fish", "Salt": "Salt", "CookedFish": "Cooked Fish",
                "CuredFish": "Cured Fish", "OldThing": "Old Thing"
            },
            "default_blueprints": ["RawFish"],
            "databox_sites_present": true,
            "blueprints": {"Salt": [{"kind": "event", "id": "Goal", "mode": 1}]}
        });
        let tech_info = serde_json::json!({
            "by_entity": {"raw-fish": {"Harvest method": "Pick"}},
            "by_tech": {"RawFish": {"Food value": "5"}},
            "fragment_placements": {
                "coverage_complete": true,
                "hosts_total": 1,
                "hosts_scanned": 1,
                "unscanned_count": 0,
                "unscanned_hosts": [],
                "parse_failures": [],
                "records": []
            }
        });
        let evidence = Evidence::from_values(
            Some(&metadata),
            Some(&identifiers),
            Some(&recipes),
            Some(&field_guide),
            Some(&planning),
            Some(&tech_info),
        );
        assert!(evidence.complete);
        for tech in ["CookedFish", "CuredFish"] {
            assert!(!evidence.tech_is_unused(tech), "{tech}");
            assert!(!evidence.recipe_is_unused(tech, true, true), "{tech}");
            assert!(!evidence.resource_is_unobtainable(tech), "{tech}");
        }
        // A legacy recipe with no positive route stays unused.
        assert!(evidence.tech_is_unused("OldThing"));
        assert!(evidence.recipe_is_unused("OldThing", true, true));

        // Old-shape tech-info (no fragment_placements marker):
        // sourced cooked and cured fish stay visible and out of
        // the Legacy group, while the unrouted legacy crafted
        // row hides on the legs that are complete.
        let mut old_tech_info = tech_info.clone();
        old_tech_info
            .as_object_mut()
            .unwrap()
            .remove("fragment_placements");
        let evidence = Evidence::from_values(
            Some(&metadata),
            Some(&identifiers),
            Some(&recipes),
            Some(&field_guide),
            Some(&planning),
            Some(&old_tech_info),
        );
        assert!(!evidence.complete);
        for tech in ["CookedFish", "CuredFish"] {
            assert!(!evidence.tech_is_unused(tech), "{tech}");
            assert!(!evidence.recipe_is_unused(tech, true, true), "{tech}");
            assert!(
                !evidence.recipe_groups_as_legacy(tech, true, true),
                "{tech}"
            );
        }
        assert!(evidence.tech_is_unused("OldThing"));
        assert!(evidence.recipe_groups_as_legacy("OldThing", true, true));
    }

    #[test]
    fn cut_recipes_using_each_other_do_not_rescue_each_other() {
        let mut values = valid_values();
        let recipes = values[2].as_array_mut().unwrap();
        recipes.push(serde_json::json!(
            {"id": "cut_a", "name": "Cut A", "tech_type": "CutA", "category": "Crafted items",
             "legacy": false, "blacklisted": true,
             "ingredients": [{"item": "cut_b", "quantity": 1}]}
        ));
        recipes.push(serde_json::json!(
            {"id": "cut_b", "name": "Cut B", "tech_type": "CutB", "category": "Crafted items",
             "legacy": false, "blacklisted": true,
             "ingredients": [{"item": "orphan", "quantity": 1}]}
        ));
        values[4]["tech_ids"]["CutA"] = serde_json::json!(12);
        values[4]["tech_ids"]["CutB"] = serde_json::json!(13);
        values[4]["names"]["CutA"] = serde_json::json!("Cut A");
        values[4]["names"]["CutB"] = serde_json::json!("Cut B");
        let evidence = evidence_from(&values);
        assert!(evidence.complete);
        assert!(evidence.recipe_is_unused("CutA", true, true));
        assert!(evidence.recipe_is_unused("CutB", true, true));
        assert!(evidence.tech_is_unused("CutA"));
        assert!(evidence.material_is_unused("CutB"));
    }

    #[test]
    fn producer_shapes_keep_evidence_complete_and_cut_items_legacy() {
        // Regression fixture mirroring the imported route evidence
        // for cut content that keeps its CraftData category: no
        // blacklist entry, no default blueprint, no databox, event
        // or analysis unlock, no field-guide source, and no use by
        // a routed recipe. One keeps a station-menu listing, one
        // keeps a fragment scan record whose fragment is placed
        // nowhere, one recipe consumes itself, and the two raw
        // materials are consumed only by legacy recipes. The
        // genuine controls are station upgrades routed by databox
        // location records and staged Constructor pieces routed
        // through a self-scanned platform. The fixture also
        // carries the producers' current shapes: tech-info's
        // normalised size fields, a flagged cyclic recipe, and
        // float field-guide counts. Those shapes are part of a
        // complete import, not malformation; rejecting any of
        // them disables classification by absence entirely.
        let mut values = valid_values();
        let crafted = [
            ("power_glide", "PowerGlide", "Workbench"),
            ("lithium_ion_battery", "LithiumIonBattery", "Workbench"),
            ("thermometer", "Thermometer", "Equipment"),
            ("terraformer", "Terraformer", "Tools"),
            ("transfuser", "Transfuser", "Tools"),
            ("centrifuge", "Centrifuge", "Interior Module"),
            ("ultra_glide_fins", "UltraGlideFins", "Workbench"),
            ("swim_charge_fins", "SwimChargeFins", "Workbench"),
            ("plasteel_tank", "PlasteelTank", "Workbench"),
            ("high_capacity_tank", "HighCapacityTank", "Workbench"),
            ("rocket_base", "RocketBase", "Constructor"),
            ("rocket_stage1", "RocketStage1", "Constructor"),
            ("rocket_stage2", "RocketStage2", "Constructor"),
            ("rocket_stage3", "RocketStage3", "Constructor"),
        ];
        let recipes = values[2].as_array_mut().unwrap();
        for (id, tech, category) in crafted {
            let ingredient = if tech == "PowerGlide" {
                "power_glide"
            } else {
                "placed"
            };
            recipes.push(serde_json::json!({
                "id": id, "name": tech, "tech_type": tech,
                "category": category, "legacy": false, "blacklisted": false,
                "grouped": true,
                "station_craftable": tech == "LithiumIonBattery",
                "menus": if tech == "LithiumIonBattery" {
                    serde_json::json!(["Workbench"])
                } else {
                    serde_json::json!([])
                },
                "ingredients": [{"item": ingredient, "quantity": 1}],
                "recipe_issue": if tech == "PowerGlide" {
                    serde_json::json!("cyclic")
                } else {
                    serde_json::Value::Null
                }
            }));
        }
        for (id, tech) in [
            ("reefback_shell", "ReefbackShell"),
            ("reefback_dna", "ReefbackDNA"),
            ("reefback_advanced_structure", "ReefbackAdvancedStructure"),
        ] {
            recipes.push(serde_json::json!({
                "id": id, "name": tech, "tech_type": tech,
                "category": "Raw materials", "legacy": false,
                "ingredients": []
            }));
        }
        for (id, tech, ingredient) in [
            (
                "hull_reinforcement_module2",
                "HullReinforcementModule2",
                "reefback_shell",
            ),
            (
                "hull_reinforcement_module3",
                "HullReinforcementModule3",
                "reefback_advanced_structure",
            ),
            (
                "hull_reinforcement_module",
                "HullReinforcementModule",
                "reefback_dna",
            ),
        ] {
            recipes.push(serde_json::json!({
                "id": id, "name": tech, "tech_type": tech,
                "category": "Crafted items", "legacy": true,
                "ingredients": [{"item": ingredient, "quantity": 1}],
                "recipe_issue": if tech == "PowerGlide" {
                    serde_json::json!("cyclic")
                } else {
                    serde_json::Value::Null
                }
            }));
        }
        for (next_id, tech) in (100..).zip(crafted.iter().map(|(_, tech, _)| *tech).chain([
            "ReefbackShell",
            "ReefbackDNA",
            "ReefbackAdvancedStructure",
            "HullReinforcementModule2",
            "HullReinforcementModule3",
            "HullReinforcementModule",
            "HullReinforcementModuleFragment",
            "TransfuserFragment",
        ])) {
            values[4]["tech_ids"][tech] = serde_json::json!(next_id);
            values[4]["names"][tech] = serde_json::json!(tech);
        }
        values[4]["blueprints"]["Transfuser"] = serde_json::json!([
            {"kind": "scan", "tech": "TransfuserFragment",
             "is_fragment": true, "encyclopedia": null}
        ]);
        values[4]["blueprints"]["HullReinforcementModule"] = serde_json::json!([
            {"kind": "scan", "tech": "HullReinforcementModuleFragment",
             "is_fragment": true, "encyclopedia": null}
        ]);
        for tech in [
            "UltraGlideFins",
            "SwimChargeFins",
            "PlasteelTank",
            "HighCapacityTank",
        ] {
            values[4]["blueprints"][tech] = serde_json::json!([
                {"kind": "location", "source": "databox", "id": tech}
            ]);
        }
        values[4]["blueprints"]["RocketBase"] = serde_json::json!([
            {"kind": "scan", "tech": "RocketBase", "is_fragment": false}
        ]);
        values[5]["by_entity"]["placed"]["container_size"] = serde_json::json!([6, 8]);
        values[5]["by_entity"]["candidate"] =
            serde_json::json!({"container_sizes": [[4, 4], [6, 8]]});
        values[5]["by_tech"]["PowerGlide"] =
            serde_json::json!({"item_size": [2, 2], "equipment_type": "Hand"});
        values[5]["by_tech"]["UltraGlideFins"] = serde_json::json!({"item_size": [2, 2]});

        let evidence = evidence_from(&values);
        assert!(evidence.complete);
        for tech in [
            "PowerGlide",
            "LithiumIonBattery",
            "Thermometer",
            "Terraformer",
            "Transfuser",
            "Centrifuge",
        ] {
            assert!(evidence.recipe_is_unused(tech, false, true), "{tech}");
            assert!(evidence.tech_is_unused(tech), "{tech}");
            assert!(evidence.material_is_unused(tech), "{tech}");
        }
        for tech in ["ReefbackShell", "ReefbackDNA", "ReefbackAdvancedStructure"] {
            assert!(evidence.recipe_is_unused(tech, false, false), "{tech}");
            assert!(evidence.tech_is_unused(tech), "{tech}");
            assert!(evidence.material_is_unused(tech), "{tech}");
        }
        for tech in [
            "UltraGlideFins",
            "SwimChargeFins",
            "PlasteelTank",
            "HighCapacityTank",
            "RocketBase",
            "RocketStage1",
            "RocketStage2",
            "RocketStage3",
        ] {
            assert!(!evidence.recipe_is_unused(tech, false, true), "{tech}");
            assert!(!evidence.tech_is_unused(tech), "{tech}");
            assert!(!evidence.material_is_unused(tech), "{tech}");
        }

        // The same import with old-shape tech-info (no
        // fragment_placements marker): the unflagged cut recipes
        // with no blueprint record hide now, the scan-route cut
        // recipe and the raw materials stay visible until Item
        // Properties and Filters is reimported, and every routed
        // control stays visible.
        let mut old_shape = values.clone();
        old_shape[5]
            .as_object_mut()
            .unwrap()
            .remove("fragment_placements");
        let evidence = evidence_from(&old_shape);
        assert!(!evidence.complete);
        assert_eq!(
            evidence.gaps,
            [EvidenceGap {
                section: "Item Properties and Filters".into(),
                detail: "tech-info.json has no fragment_placements marker".into(),
            }]
        );
        for tech in [
            "PowerGlide",
            "LithiumIonBattery",
            "Thermometer",
            "Terraformer",
            "Centrifuge",
        ] {
            assert!(evidence.recipe_is_unused(tech, false, true), "{tech}");
            assert!(
                evidence.recipe_groups_as_legacy(tech, false, true),
                "{tech}"
            );
            assert!(evidence.tech_is_unused(tech), "{tech}");
            assert!(evidence.material_is_unused(tech), "{tech}");
        }
        // Scan record: its fragment may be roll-placed in the
        // evidence the old import never recorded. The badge
        // names the remedying Import Data row.
        assert!(
            evidence
                .reimport_notice()
                .unwrap()
                .contains("Map Features → Map Objects (Item Properties and Filters)")
        );
        for (tech, legacy) in [("Transfuser", false), ("HullReinforcementModule", true)] {
            assert!(!evidence.recipe_is_unused(tech, legacy, true), "{tech}");
            assert!(
                !evidence.recipe_groups_as_legacy(tech, legacy, true),
                "{tech}"
            );
            assert!(!evidence.tech_is_unused(tech), "{tech}");
        }
        for tech in ["ReefbackShell", "ReefbackDNA", "ReefbackAdvancedStructure"] {
            assert!(!evidence.recipe_is_unused(tech, false, false), "{tech}");
            assert!(!evidence.tech_is_unused(tech), "{tech}");
        }
        for tech in [
            "UltraGlideFins",
            "SwimChargeFins",
            "PlasteelTank",
            "HighCapacityTank",
            "RocketBase",
            "RocketStage1",
            "RocketStage2",
            "RocketStage3",
        ] {
            assert!(!evidence.recipe_is_unused(tech, false, true), "{tech}");
            assert!(!evidence.tech_is_unused(tech), "{tech}");
        }

        // Malformed size shapes are still incomplete evidence for
        // the tech-info shape leg.
        for malformed in [
            serde_json::json!({"item_size": [0, 2]}),
            serde_json::json!({"item_size": "2x2"}),
            serde_json::json!({"container_sizes": [[4, 4]]}),
            serde_json::json!({"container_size": [6]}),
        ] {
            let mut broken = values.clone();
            broken[5]["by_tech"]["PowerGlide"] = malformed;
            assert!(!evidence_from(&broken).complete);
        }
    }

    #[test]
    fn incomplete_evidence_never_hides_a_resource_or_legacy_tech() {
        let evidence = Evidence::from_values(None, None, None, None, None, None);
        assert!(!evidence.resource_is_unobtainable("OrphanOre"));
        assert!(!evidence.recipe_is_unused("OrphanOre", false, false));
        assert!(!evidence.tech_is_unused("LegacyThing"));
        assert!(!evidence.recipe_is_unused("LegacyThing", true, true));
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn bounded_read_rejects_oversized_and_symlink_files() {
        let root =
            std::env::temp_dir().join(format!("atlas-reachability-bounded-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let small = root.join("small.json");
        std::fs::write(&small, b"{}").unwrap();
        assert_eq!(read_bounded_bytes(&small, 2).unwrap(), b"{}");
        assert!(read_bounded_bytes(&small, 1).is_none());
        #[cfg(unix)]
        {
            let link = root.join("link.json");
            std::os::unix::fs::symlink(&small, &link).unwrap();
            assert!(read_bounded_bytes(&link, 2).is_none());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shared_cache_reuses_snapshot_and_manifest_hash_gates_stale_files() {
        let root =
            std::env::temp_dir().join(format!("atlas-reachability-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let values = valid_values();
        let mut files = serde_json::Map::new();
        for (name, value) in [
            ("metadata.json", &values[0]),
            ("entity-identifiers.json", &values[1]),
            ("recipes.json", &values[2]),
            ("food-rules.json", &values[3]),
            ("garden-rules.json", &values[3]),
            ("renewable-rules.json", &values[3]),
            ("blueprint-rules.json", &values[4]),
            ("tech-info.json", &values[5]),
        ]
        .iter()
        {
            let bytes = serde_json::to_vec(value).unwrap();
            files.insert(
                (*name).to_owned(),
                serde_json::json!({"bytes": bytes.len(), "sha256": sha256_hex(&bytes)}),
            );
            std::fs::write(root.join(name), bytes).unwrap();
        }
        let manifest = serde_json::json!({
            "format_version": 2,
            "game_id": "subnautica",
            "files": files
        });
        std::fs::write(
            root.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();

        let first = Evidence::load_cached(&root);
        let second = Evidence::load_cached(&root);
        assert!(Arc::ptr_eq(&first, &second));
        assert!(first.resource_is_unobtainable("OrphanOre"));

        // Same valid JSON shape, but no longer the file the manifest
        // describes: stale evidence must not hide anything.
        let mut stale = values[2].clone();
        stale[0]["name"] = serde_json::json!("Placed Ore Renamed");
        std::fs::write(
            root.join("recipes.json"),
            serde_json::to_vec(&stale).unwrap(),
        )
        .unwrap();
        let stale = Evidence::load_cached(&root);
        assert!(!Arc::ptr_eq(&first, &stale));
        assert!(!stale.complete);
        assert!(!stale.resource_is_unobtainable("OrphanOre"));
        // The stale file is recipes.json, so the recipe leg
        // fails and crafted rows stay visible; the gap names
        // the Recipes section and the manifest mismatch.
        assert_eq!(
            stale.gaps,
            [EvidenceGap {
                section: "Recipes".into(),
                detail: "recipes.json does not match manifest.json".into(),
            }]
        );
        assert!(!stale.recipe_is_unused("CraftedOre", false, true));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn split_evidence_is_complete_only_with_every_part() {
        let root =
            std::env::temp_dir().join(format!("atlas-reachability-split-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let values = valid_values();
        let write = |name: &str, value: &Value| {
            std::fs::write(root.join(name), serde_json::to_vec(value).unwrap()).unwrap();
        };
        write("metadata.json", &values[0]);
        write("entity-identifiers.json", &values[1]);
        write("recipes.json", &values[2]);
        for part in ["food-rules", "garden-rules", "renewable-rules"] {
            write(&format!("{part}.json"), &values[3]);
        }
        write("blueprint-rules.json", &values[4]);
        write("tech-info.json", &values[5]);
        let evidence = Evidence::load_cached(&root);
        assert!(evidence.complete);
        assert!(evidence.resource_is_unobtainable("OrphanOre"));
        // A missing part breaks its leg, however coherent the
        // rest: sourced evidence is incomplete, so crafted rows
        // stay visible and the gap names the missing section.
        std::fs::remove_file(root.join("renewable-rules.json")).unwrap();
        let evidence = Evidence::load_cached(&root);
        assert!(!evidence.complete);
        assert!(!evidence.resource_is_unobtainable("OrphanOre"));
        assert!(!evidence.recipe_is_unused("CraftedOre", false, true));
        assert!(evidence.gaps.iter().any(|gap| {
            gap.section == "Resource Renewal"
                && gap.detail == "renewable-rules.json is missing or unreadable"
        }));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fuel_unused_requires_no_route_and_no_current_recipe() {
        let mut values = valid_values();
        // Sourced harvest output proves the sample obtainable.
        values[3]["resources"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "tech": "PlacedOre", "name": "Placed Ore", "category": "harvest",
                "source": ["Knife"],
                "outputs": [{"tech": "OrphanOre", "name": "Orphan Ore"}],
                "statistics": {"harvest_output_tech": "DroppedOre"}
            }));
        // CutEgg carries only a merged prefab identity, like the
        // cut biome eggs: superset identifiers stay complete
        // evidence, and the identity is not placement.
        values[4]["tech_ids"]["CutEgg"] = serde_json::json!(12);
        values[4]["names"]["CutEgg"] = serde_json::json!("Cut Egg");
        values[1]["cut-egg-prefab"] = serde_json::json!({
            "tech_name": "CutEgg", "tech_id": null,
            "prefab_id": "cut-egg-prefab", "source": "prefab_data"
        });
        values[3]["coverage"]["resources"] = serde_json::json!(3);
        values[3]["coverage"]["resource_rules"] = serde_json::json!(2);
        let evidence = evidence_from(&values);
        assert!(evidence.complete);
        assert!(!evidence.fuel_is_unused("OrphanOre"));
        assert!(!evidence.fuel_is_unused("DroppedOre"));
        assert!(!evidence.fuel_is_unused("CraftedOre"));
        assert!(evidence.fuel_is_unused("CutEgg"));
        assert!(!Evidence::default().fuel_is_unused("CutEgg"));
    }
}
