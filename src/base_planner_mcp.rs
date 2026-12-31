//! Transactional AI edits use the same rule, cost, energy and undo engines as the UI.
use super::*;
use serde_json::{Value, json};
fn revision(plan: &Plan) -> String {
    let bytes = serde_json::to_vec(plan).unwrap();
    let mut h = 0xcbf29ce484222325u64;
    for b in bytes {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3)
    }
    format!("{h:016x}")
}
fn summary_value(s: &crate::base_planner_energy::Summary) -> Value {
    json!({"integrity":s.integrity,"integrity_known":s.integrity_known,"production_per_second":s.production,"consumption_per_second":s.consumption,"capacity":s.capacity,"unknown":s.unknown,"assumptions":s.assumptions,"networks":s.networks.iter().map(|n|json!({"members":n.members,"integrity":n.integrity})).collect::<Vec<_>>()})
}
fn strict_keys(value: &Value, allowed: &[&str]) -> Result<(), String> {
    let o = value.as_object().ok_or("Expected an object")?;
    if let Some(k) = o.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(format!("Unknown base-design field: {k}"));
    }
    Ok(())
}
impl Planner {
    pub(crate) fn mcp_catalog(&self, query: &str, offset: usize, limit: usize) -> Value {
        let query = query.to_lowercase();
        let pieces: Vec<_> = self
            .data
            .pieces
            .iter()
            .filter(|p| {
                Self::catalog_piece_visible(p)
                    && format!("{} {} {}", p.key(), p.name, p.category.join(" "))
                        .to_lowercase()
                        .contains(&query)
            })
            .collect();
        json!({"game":crate::game_profile::active().id(),"source":"builder-catalogue.json, placement-rules.json","cell_size_metres":rules::CELL_SIZE,"catalog_error":self.error,"total":pieces.len(),"offset":offset,"pieces":pieces.into_iter().skip(offset).take(limit).collect::<Vec<_>>(),"rules":self.data.rules,"limitations":"Imported offline placement rules and estimates. Live terrain obstruction, foundation support, Unity physics and exact connection variants require visual/in-game inspection. Positions are local metres; depth is the plan datum below sea level."})
    }
    pub(crate) fn mcp_options(&self, parent_id: u64) -> Result<Value, String> {
        let placement = self
            .plan
            .placements
            .iter()
            .find(|p| p.id == parent_id)
            .ok_or("Unknown parent_id")?;
        let owner = rules::find_piece(&self.data.pieces, &placement.tech)
            .ok_or("Missing parent metadata")?;
        let blocked = rules::blocked_walls(&self.data.pieces, &self.plan.placements, parent_id);
        let walls=(0..rules::wall_count(owner)).map(|slot| {
            let transform=rules::wall_transform(owner,placement,slot);
            let allowed=self.data.pieces.iter().filter(|p|p.is_interior() && rules::interior_allowed(&self.data.pieces,&self.plan.placements,&self.plan.attachments,parent_id,p,Some(slot)).is_ok()).map(|p|p.key()).collect::<Vec<_>>();
            json!({"slot":slot,"world_position":transform.map(|t|t.0),"normal":transform.map(|t|t.1),"connected":blocked.contains(&slot),"attachments":self.plan.attachments.iter().filter(|a|a.parent_id==parent_id && a.wall_slot==Some(slot)).map(|a|a.id).collect::<Vec<_>>(),"allowed_techs":allowed})
        }).collect::<Vec<_>>();
        let sockets=owner.connectors.iter().map(|c|json!({"position":rules::world(c.position,placement),"normal":rules::rotate(c.normal.map(|v|v as f32),placement.yaw),"kind":c.kind})).collect::<Vec<_>>();
        let free = self
            .data
            .pieces
            .iter()
            .filter(|p| {
                p.is_interior()
                    && rules::interior_allowed(
                        &self.data.pieces,
                        &self.plan.placements,
                        &self.plan.attachments,
                        parent_id,
                        p,
                        None,
                    )
                    .is_ok()
            })
            .map(|p| p.key())
            .collect::<Vec<_>>();
        Ok(
            json!({"game":crate::game_profile::active().id(),"revision":revision(&self.plan),"parent_id":parent_id,"wall_slots":walls,"connectors":sockets,"allowed_without_wall_slot":free,"cell_size_metres":rules::CELL_SIZE,"limitations":"Authored socket and slot restrictions; does not certify live terrain or Unity collision clearance."}),
        )
    }
    pub(crate) fn mcp_state(&self) -> Value {
        json!({"game":crate::game_profile::active().id(),"revision":revision(&self.plan),"plan":self.plan,"summary":summary_value(&self.summary()),"catalog_error":self.error,"workspace":self.workspace_path,"limits":{"pieces_per_request":2000,"coordinates_metres":100000}})
    }
    pub(crate) fn mcp_apply(
        &mut self,
        value: &Value,
        apply: bool,
        expected: Option<&str>,
    ) -> Result<Value, String> {
        if self.data.pieces.is_empty() {
            return Err("Import Base Planning data first".into());
        }
        strict_keys(
            value,
            &[
                "placements",
                "attachments",
                "free_placements",
                "disabled_partitions",
                "depth",
                "daylight",
                "base_names",
                "gathered",
            ],
        )?;
        for p in value["placements"].as_array().into_iter().flatten() {
            strict_keys(
                p,
                &[
                    "id",
                    "base_id",
                    "tech",
                    "position",
                    "yaw",
                    "charging",
                    "temperature",
                    "unpowered",
                    "charging_capacity",
                ],
            )?
        }
        for a in value["attachments"].as_array().into_iter().flatten() {
            strict_keys(
                a,
                &[
                    "id",
                    "parent_id",
                    "tech",
                    "wall_slot",
                    "charging",
                    "temperature",
                    "fuel",
                    "fuel_items",
                ],
            )?
        }
        for item in value["free_placements"].as_array().into_iter().flatten() {
            strict_keys(
                item,
                &[
                    "id",
                    "base_id",
                    "tech",
                    "position",
                    "rotation",
                    "charging",
                    "temperature",
                ],
            )?
        }
        let plan: Plan =
            serde_json::from_value(self.check_shared(value)?).map_err(|e| e.to_string())?;
        if plan.placements.len() + plan.attachments.len() + plan.free_placements.len() > 2000 {
            return Err("AI edits are limited to 2000 components per request".into());
        }
        let mut plan = plan;
        super::saves::normalize_partitions(&mut plan);
        let validation_started = std::time::Instant::now();
        for placement in &plan.placements {
            if validation_started.elapsed() > std::time::Duration::from_secs(5) {
                return Err(
                    "Validation exceeded the interactive budget; use a smaller design".into(),
                );
            }
            let piece = rules::find_piece(&self.data.pieces, &placement.tech)
                .ok_or("Unknown builder piece")?;
            let other: Vec<_> = plan
                .placements
                .iter()
                .filter(|p| p.id != placement.id)
                .cloned()
                .collect();
            let attachments: Vec<_> = plan
                .attachments
                .iter()
                .filter(|a| a.parent_id != placement.id)
                .cloned()
                .collect();
            rules::validate_with_attachments(
                piece,
                &self.data.pieces,
                &other,
                &attachments,
                &rules::Candidate {
                    position: placement.position,
                    yaw: placement.yaw,
                    ..Default::default()
                },
            )
            .map_err(|e| format!("{} (#{}): {e}", piece.name, placement.id))?;
        }
        let mut attachments = vec![];
        for attachment in &plan.attachments {
            let piece = rules::find_piece(&self.data.pieces, &attachment.tech)
                .ok_or("Unknown interior piece")?;
            rules::interior_allowed(
                &self.data.pieces,
                &plan.placements,
                &attachments,
                attachment.parent_id,
                piece,
                attachment.wall_slot,
            )
            .map_err(|e| format!("{} (#{}): {e}", piece.name, attachment.id))?;
            attachments.push(attachment.clone());
        }
        for item in &plan.free_placements {
            rules::find_piece(&self.data.pieces, &item.tech)
                .ok_or("Unknown free-standing piece")?;
            if item.base_id != 0
                && !plan.placements.iter().any(|placement| {
                    placement.base_id == item.base_id || placement.id == item.base_id
                })
            {
                return Err(format!(
                    "Free-standing piece #{} has no base in this design",
                    item.id
                ));
            }
        }
        let totals = crate::base_planner_energy::totals_with_free(
            &self.data.rules,
            &self.data.pieces,
            &plan.placements,
            &plan.attachments,
            &plan.free_placements,
            plan.depth,
            plan.daylight,
        );
        let (selected, unknown_recipes, build_time_seconds) = super::material_counts(
            &self.catalog,
            &self.data.pieces,
            plan.placements
                .iter()
                .map(|p| &p.tech)
                .chain(plan.attachments.iter().map(|a| &a.tech))
                .chain(plan.free_placements.iter().map(|item| &item.tech)),
        );
        let materials = self
            .catalog
            .with_inventory(
                &MaterialPlan {
                    selected,
                    gathered: Default::default(),
                },
                &BTreeMap::new(),
            )
            .map(|n| Catalog::totals(&n))?;
        let before_revision = revision(&self.plan);
        if apply {
            if expected != Some(before_revision.as_str()) {
                return Err("Base changed, or expected_revision is missing. Read atlas_base_state and preview again before editing.".into());
            }
            let before = self.plan.clone();
            let next_id = self.next_id;
            self.apply_saved_plan(plan.clone(), true)?;
            if let Err(error) = self.checkpoint_workspace() {
                self.plan = before;
                self.next_id = next_id;
                self.dirty = true;
                return Err(format!(
                    "Design was not applied because its checkpoint failed: {error}"
                ));
            }
            self.record_edit(before);
        }
        Ok(
            json!({"applied":apply,"valid":true,"revision":if apply{revision(&self.plan)}else{before_revision},"plan":plan,"summary":summary_value(&totals),"raw_materials":materials,"unknown_recipes":unknown_recipes,"build_time_seconds":build_time_seconds,"limitations":"Validation uses Atlas's imported offline placement rules for structural and slot components. Free placements are preserved at their stated transform without game-accurate placement validation. It does not simulate live game terrain, dynamic obstructions or Unity physics. Power depends on the explicit depth, sunlight, temperature and charging assumptions."}),
        )
    }
    pub(crate) fn mcp_view(&mut self, args: &Value) -> Result<Value, String> {
        if args["fit"].as_bool() == Some(true) {
            // Change camera mode before framing: switching from first person
            // reconstructs an orbit target and must not overwrite the new fit.
            self.view.automation_view(
                &json!({"first_person":args["first_person"].as_bool().unwrap_or(false)}),
            )?;
            self.view.frame_plan(
                self.plan
                    .placements
                    .iter()
                    .map(|p| p.position)
                    .chain(self.plan.free_placements.iter().map(|item| item.position)),
            );
        }
        self.view.automation_view(args)
    }
    pub(crate) fn mcp_library(&mut self) -> Value {
        self.library.automation_list()
    }
    pub(crate) fn mcp_load(
        &mut self,
        file: &str,
        apply: bool,
        expected: Option<&str>,
    ) -> Result<Value, String> {
        let plan = self.library.automation_read(file)?;
        self.mcp_apply(
            &serde_json::to_value(plan).map_err(|e| e.to_string())?,
            apply,
            expected,
        )
    }
    pub(crate) fn mcp_edit(
        &mut self,
        operations: &[Value],
        apply: bool,
        expected: Option<&str>,
    ) -> Result<Value, String> {
        if operations.is_empty() || operations.len() > 100 {
            return Err("Use 1–100 edits in one transaction".into());
        }
        let mut value = serde_json::to_value(&self.plan).map_err(|e| e.to_string())?;
        let mut next = self.next_id;
        let mut created = vec![];
        for operation in operations {
            let op = operation["op"].as_str().ok_or("Each edit needs an op")?;
            match op {
                "place" | "attach" | "free" => {
                    let allowed = if op == "place" {
                        &[
                            "op",
                            "id",
                            "base_id",
                            "tech",
                            "position",
                            "yaw",
                            "temperature",
                            "charging",
                            "unpowered",
                            "charging_capacity",
                        ][..]
                    } else if op == "attach" {
                        &[
                            "op",
                            "id",
                            "parent_id",
                            "tech",
                            "wall_slot",
                            "temperature",
                            "charging",
                            "fuel",
                            "fuel_items",
                        ][..]
                    } else {
                        &[
                            "op",
                            "id",
                            "base_id",
                            "tech",
                            "position",
                            "rotation",
                            "temperature",
                            "charging",
                        ][..]
                    };
                    strict_keys(operation, allowed)?;
                    let mut piece = operation.clone();
                    piece.as_object_mut().unwrap().remove("op");
                    let id = if let Some(id) = piece.get("id") {
                        id.as_u64().ok_or("Invalid component ID")?
                    } else {
                        next
                    };
                    next = next.max(id.checked_add(1).ok_or("Component ID overflow")?);
                    piece["id"] = json!(id);
                    if matches!(op, "place" | "free") && piece.get("position").is_none() {
                        return Err("A placed piece needs world-local position [x,y,z]".into());
                    }
                    if op == "free" && piece.get("rotation").is_none() {
                        return Err("A free-standing piece needs rotation [x,y,z,w]".into());
                    }
                    value[match op {
                        "place" => "placements",
                        "attach" => "attachments",
                        _ => "free_placements",
                    }]
                    .as_array_mut()
                    .unwrap()
                    .push(piece);
                    created.push(id);
                }
                "remove" => {
                    strict_keys(operation, &["op", "id"])?;
                    let id = operation["id"].as_u64().ok_or("Missing component ID")?;
                    let exists =
                        ["placements", "attachments", "free_placements"]
                            .iter()
                            .any(|key| {
                                value[*key]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .any(|p| p["id"] == id)
                            });
                    if !exists {
                        return Err(format!("Unknown component #{id}"));
                    }
                    // Same Ordered Removal option as the planner
                    // UI: on keeps the attached-first blocker, off
                    // cascades to attached/joining pieces.
                    let mut removed: std::collections::BTreeSet<u64> =
                        std::iter::once(id).collect();
                    let mut removed_bases = std::collections::BTreeSet::new();
                    if let Ok(plan) = serde_json::from_value::<super::Plan>(value.clone()) {
                        if !self.ordered_removal {
                            removed = rules::removal_cascade(
                                &self.data.pieces,
                                &plan.placements,
                                &plan.attachments,
                                &removed,
                            );
                        }
                        if let Some(blocker) = rules::deconstruction_blocker(
                            &self.data.pieces,
                            &plan.placements,
                            &plan.attachments,
                            &removed,
                        ) {
                            return Err(blocker);
                        }
                        removed_bases = plan
                            .placements
                            .iter()
                            .filter(|p| removed.contains(&p.id))
                            .map(|p| if p.base_id == 0 { p.id } else { p.base_id })
                            .filter(|base_id| {
                                !plan.placements.iter().any(|p| {
                                    !removed.contains(&p.id)
                                        && (p.base_id == *base_id || p.id == *base_id)
                                })
                            })
                            .collect();
                    }
                    let gone = |row: &Value| {
                        row["id"]
                            .as_u64()
                            .is_some_and(|row_id| removed.contains(&row_id))
                    };
                    value["placements"]
                        .as_array_mut()
                        .unwrap()
                        .retain(|p| !gone(p));
                    value["attachments"].as_array_mut().unwrap().retain(|p| {
                        !gone(p)
                            && !p["parent_id"]
                                .as_u64()
                                .is_some_and(|parent| removed.contains(&parent))
                    });
                    if let Some(rows) = value["disabled_partitions"].as_array_mut() {
                        rows.retain(|p| {
                            !gone(p)
                                && !p["parent_id"]
                                    .as_u64()
                                    .is_some_and(|parent| removed.contains(&parent))
                        });
                    }
                    value["free_placements"]
                        .as_array_mut()
                        .unwrap()
                        .retain(|p| {
                            !gone(p)
                                && !p["base_id"]
                                    .as_u64()
                                    .is_some_and(|base| removed_bases.contains(&base))
                        });
                }
                "update" => {
                    strict_keys(
                        operation,
                        &[
                            "op",
                            "id",
                            "position",
                            "yaw",
                            "rotation",
                            "base_id",
                            "temperature",
                            "charging",
                            "unpowered",
                            "charging_capacity",
                            "fuel",
                            "fuel_items",
                        ],
                    )?;
                    let id = operation["id"].as_u64().ok_or("Missing component ID")?;
                    let key = if value["placements"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|p| p["id"] == id)
                    {
                        "placements"
                    } else if value["free_placements"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|p| p["id"] == id)
                    {
                        "free_placements"
                    } else {
                        "attachments"
                    };
                    let piece = value[key]
                        .as_array_mut()
                        .unwrap()
                        .iter_mut()
                        .find(|p| p["id"] == id)
                        .ok_or("Unknown component")?;
                    for (k, v) in operation.as_object().unwrap() {
                        if !matches!(k.as_str(), "id" | "op") {
                            piece[k] = v.clone();
                        }
                    }
                }
                "assumptions" => {
                    strict_keys(operation, &["op", "depth", "daylight"])?;
                    for key in ["depth", "daylight"] {
                        if let Some(v) = operation.get(key) {
                            value[key] = v.clone()
                        }
                    }
                }
                "name" => {
                    strict_keys(operation, &["op", "base_id", "name"])?;
                    let id = operation["base_id"].as_u64().ok_or("Missing base_id")?;
                    let name = operation["name"]
                        .as_str()
                        .filter(|n| !n.is_empty() && n.len() <= 256)
                        .ok_or("Invalid base name")?;
                    value["base_names"][id.to_string()] = json!(name);
                }
                _ => return Err(format!("Unknown base edit: {op}")),
            }
        }
        let mut result = self.mcp_apply(&value, apply, expected)?;
        result["created_ids"] = json!(created);
        Ok(result)
    }
    pub(crate) fn mcp_save(&mut self, name: &str) -> Result<Value, String> {
        let path = self.library.write_save(name, &self.plan)?;
        self.library.refresh();
        Ok(
            json!({"saved":path,"game":crate::game_profile::active().id(),"revision":revision(&self.plan)}),
        )
    }
    pub(crate) fn mcp_history(&mut self, redo: bool, expected: &str) -> Result<Value, String> {
        if expected != revision(&self.plan) {
            return Err("Base changed; read atlas_base_state before undo/redo".into());
        }
        self.automation_history(redo)?;
        Ok(self.mcp_state())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture {
        planner: Planner,
        root: PathBuf,
    }
    impl Fixture {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("atlas-mcp-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let mut planner = Planner::new(root.join("data"), root.join("state"));
            planner.data.pieces = vec![Piece {
                id: "room".into(),
                tech: "BaseRoom".into(),
                name: "Room".into(),
                kind: "base_cell".into(),
                cell_type: "Room".into(),
                grid_cells: vec![[0, 0, 0]],
                recipe_id: "room-recipe".into(),
                ..Default::default()
            }]
            .into();
            planner.catalog=Catalog::parse(r#"[{"id":"room-recipe","name":"Room","tech_type":"BaseRoom","category":"Builder","ingredients":[{"item":"ti","quantity":2}]},{"id":"ti","name":"Titanium","category":"Raw"}]"#).unwrap();
            Self { planner, root }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
    fn design() -> Value {
        json!({"placements":[{"id":1,"base_id":1,"tech":"BaseRoom","position":[0,0,0],"yaw":0}],"attachments":[],"depth":20,"daylight":1})
    }
    #[test]
    fn previews_costs_and_edits_use_revision_undo_and_checkpoint() {
        let mut f = Fixture::new("transaction");
        let before = f.planner.mcp_state();
        let result = f.planner.mcp_apply(&design(), false, None).unwrap();
        assert_eq!(result["raw_materials"]["ti"], 2);
        assert_eq!(f.planner.mcp_state()["revision"], before["revision"]);
        assert!(f.planner.mcp_apply(&design(), true, Some("stale")).is_err());
        let result = f
            .planner
            .mcp_apply(&design(), true, before["revision"].as_str())
            .unwrap();
        assert_eq!(f.planner.plan.placements.len(), 1);
        assert!(f.planner.workspace_path.is_file());
        let undone = f
            .planner
            .mcp_history(false, result["revision"].as_str().unwrap())
            .unwrap();
        assert!(f.planner.plan.placements.is_empty());
        f.planner
            .mcp_history(true, undone["revision"].as_str().unwrap())
            .unwrap();
        assert_eq!(f.planner.plan.placements.len(), 1);
    }
    #[test]
    fn free_placements_are_preserved_costed_and_editable() {
        let mut f = Fixture::new("free");
        f.planner.data.pieces = vec![
            Piece {
                id: "room".into(),
                tech: "BaseRoom".into(),
                name: "Room".into(),
                kind: "base_cell".into(),
                cell_type: "Room".into(),
                grid_cells: vec![[0, 0, 0]],
                recipe_id: "room-recipe".into(),
                ..Default::default()
            },
            Piece {
                id: "fabricator".into(),
                tech: "Fabricator".into(),
                name: "Fabricator".into(),
                recipe_id: "fabricator-recipe".into(),
                ..Default::default()
            },
        ]
        .into();
        f.planner.catalog = Catalog::parse(r#"[{"id":"room-recipe","name":"Room","tech_type":"BaseRoom","category":"Builder","ingredients":[{"item":"ti","quantity":2}]},{"id":"fabricator-recipe","name":"Fabricator","tech_type":"Fabricator","category":"Builder","ingredients":[{"item":"ti","quantity":3}]},{"id":"ti","name":"Titanium","category":"Raw"}]"#).unwrap();
        let mut value = design();
        value["free_placements"] = json!([{
            "id":2,"base_id":1,"tech":"Fabricator","position":[1,2,3],
            "rotation":[0,std::f32::consts::FRAC_1_SQRT_2,0,std::f32::consts::FRAC_1_SQRT_2],"charging":false,"temperature":20
        }]);
        let preview = f.planner.mcp_apply(&value, false, None).unwrap();
        assert_eq!(preview["raw_materials"]["ti"], 5);
        assert_eq!(preview["plan"]["free_placements"][0]["id"], 2);
        let revision = f.planner.mcp_state()["revision"]
            .as_str()
            .unwrap()
            .to_owned();
        f.planner.mcp_apply(&value, true, Some(&revision)).unwrap();
        assert_eq!(f.planner.plan.free_placements.len(), 1);
        let revision = f.planner.mcp_state()["revision"]
            .as_str()
            .unwrap()
            .to_owned();
        f.planner
            .mcp_edit(
                &[json!({"op":"update","id":2,"position":[4,5,6],"rotation":[0,0,0,1]})],
                true,
                Some(&revision),
            )
            .unwrap();
        assert_eq!(f.planner.plan.free_placements[0].position, [4.0, 5.0, 6.0]);
        assert_eq!(
            f.planner.plan.free_placements[0].rotation,
            [0.0, 0.0, 0.0, 1.0]
        );
        let revision = f.planner.mcp_state()["revision"]
            .as_str()
            .unwrap()
            .to_owned();
        f.planner
            .mcp_edit(&[json!({"op":"remove","id":2})], true, Some(&revision))
            .unwrap();
        assert!(f.planner.plan.free_placements.is_empty());
    }

    #[test]
    fn invalid_layout_unknown_fields_and_failed_persistence_do_not_change_the_plan() {
        let mut f = Fixture::new("rollback");
        let before = f.planner.mcp_state();
        let mut overlap = design();
        let mut room = overlap["placements"][0].clone();
        room["id"] = json!(2);
        overlap["placements"].as_array_mut().unwrap().push(room);
        assert!(
            f.planner
                .mcp_apply(&overlap, false, None)
                .unwrap_err()
                .contains("Overlaps")
        );
        let mut typo = design();
        typo["depht"] = json!(200);
        assert!(f.planner.mcp_apply(&typo, false, None).is_err());
        f.planner.workspace_path = f.root.join("blocked");
        std::fs::create_dir_all(&f.planner.workspace_path).unwrap();
        assert!(
            f.planner
                .mcp_apply(&design(), true, before["revision"].as_str())
                .unwrap_err()
                .contains("checkpoint failed")
        );
        assert_eq!(f.planner.mcp_state()["revision"], before["revision"]);
        assert_eq!(f.planner.next_id, 1);
    }
    #[test]
    fn fitting_after_a_camera_mode_change_keeps_the_design_in_view() {
        let mut f = Fixture::new("camera");
        let revision = f.planner.mcp_state()["revision"]
            .as_str()
            .unwrap()
            .to_owned();
        f.planner
            .mcp_apply(&design(), true, Some(&revision))
            .unwrap();
        for first_person in [false, true, false] {
            let view = f
                .planner
                .mcp_view(&json!({"fit":true,"first_person":first_person}))
                .unwrap();
            assert_eq!(view["target"], json!([7.5, 7.5, 7.5]));
            assert_eq!(view["first_person"], first_person);
        }
    }
    #[test]
    fn component_batches_are_atomic_and_allocated_ids_are_stable_in_preview() {
        let mut f = Fixture::new("batch");
        let start = f.planner.mcp_state();
        let operations = vec![
            json!({"op":"place","tech":"BaseRoom","position":[0,0,0]}),
            json!({"op":"name","base_id":1,"name":"AI base"}),
        ];
        let preview = f.planner.mcp_edit(&operations, false, None).unwrap();
        assert_eq!(preview["created_ids"], json!([1]));
        assert_eq!(f.planner.next_id, 1);
        let applied = f
            .planner
            .mcp_edit(&operations, true, start["revision"].as_str())
            .unwrap();
        assert_eq!(applied["created_ids"], json!([1]));
        assert_eq!(f.planner.plan.placements.len(), 1);
        let before = f.planner.mcp_state();
        let overlap = vec![json!({"op":"place","tech":"BaseRoom","position":[0,0,0]})];
        assert!(
            f.planner
                .mcp_edit(&overlap, true, before["revision"].as_str())
                .is_err()
        );
        assert_eq!(f.planner.mcp_state()["revision"], before["revision"]);
        assert!(
            f.planner
                .library
                .automation_read("../../outside.json")
                .is_err()
        );
    }
}
