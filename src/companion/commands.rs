//! Console commands extracted from the selected game's handlers.
use super::*;
use crate::ui_polish::HoverTextOnce as _;

#[derive(Clone, Default, serde::Deserialize)]
pub struct CommandParameter {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub values: Vec<String>,
    /// Proven effective range from a clamp in the handler; either
    /// bound may be open. Absent means no range is proven.
    #[serde(default)]
    pub range: Option<(Option<f64>, Option<f64>)>,
    /// Enum type whose members are this parameter's allowed values;
    /// resolved into `values` at parse time.
    #[serde(default)]
    pub domain: Option<String>,
}

#[derive(Clone, Default, serde::Deserialize)]
pub struct Command {
    pub name: String,
    #[serde(default)]
    pub parameters: Vec<CommandParameter>,
    #[serde(default)]
    pub usage: String,
    #[serde(default)]
    pub sources: Vec<String>,
    /// "not-registered" or "no-handler" when the game code proves
    /// typing the command does nothing.
    #[serde(default)]
    pub unavailable: Option<String>,
}

#[derive(Default, serde::Deserialize)]
struct CommandFile {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    commands: Vec<Command>,
    /// Handlers SchemaProbe could not decompile. Their commands or
    /// parameters may be missing, so the list is incomplete.
    #[serde(default)]
    failures: Vec<serde_json::Value>,
    #[serde(default)]
    value_domains: std::collections::BTreeMap<String, Vec<String>>,
}

/// Command descriptions verified against handler code, kept in a
/// separate repo file. Assumed descriptions carry an "Assumed: "
/// prefix in the file itself, so uncertainty is visible in the UI.
fn command_description(name: &str) -> Option<&'static str> {
    static DESCRIPTIONS: std::sync::OnceLock<std::collections::BTreeMap<String, String>> =
        std::sync::OnceLock::new();
    let descriptions = DESCRIPTIONS.get_or_init(|| {
        serde_json::from_str(include_str!("../../docs/command-descriptions.json"))
            .unwrap_or_default()
    });
    descriptions
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// Command groups in display order. Known commands are grouped by
/// what they do; anything imported that is not listed here (extra
/// or undocumented commands from a modified install) falls into
/// Other rather than being hidden.
const COMMAND_GROUPS: [&str; 10] = [
    "Travel", "Items", "Player", "Building", "Story", "Vehicles", "World", "Camera", "Debug",
    "Other",
];

fn command_group(name: &str) -> &'static str {
    let name = name.to_ascii_lowercase();
    match name.as_str() {
        // Teleporting and scene loading.
        "batch" | "biome" | "chunk" | "goto" | "gotofast" | "gotospam" | "gotostop"
        | "hatchingtime" | "randomstart" | "sandbox" | "scene" | "spawnnearby" | "sub" | "warp"
        | "warpforward" | "warpme" => "Travel",
        // Giving, spawning and managing items.
        "charge" | "clearinventory" | "create" | "cyclopsupgrades" | "eggs" | "equipment"
        | "exosuitarms" | "exosuitupgrades" | "fishes" | "item" | "logpendingitems" | "madloot"
        | "niceloot" | "pendingitem" | "precursorkeys" | "randomloot" | "randomsupplyloot"
        | "resourcesfor" | "resizestorage" | "rotfood" | "seaglide" | "seamothupgrades"
        | "sizeref" | "spawn" | "spawnloot" | "tools" | "vehicleupgrades" => "Items",
        // Player state, movement and game mode.
        "creative" | "damage" | "fastswim" | "firstuse" | "fly" | "freecam" | "freedom"
        | "ghost" | "hardcore" | "infect" | "infectionreveal" | "instagib" | "interpolate"
        | "invisible" | "kill" | "nitrogen" | "nodamage" | "nosurvival" | "oxygen"
        | "playerinfection" | "radiation" | "resetmotormode" | "seal" | "shark" | "shotgun"
        | "sonic" | "survival" | "swimx" | "takedamage" => "Player",
        // Bases, building, crafting and blueprints.
        "addlocked"
        | "autobuildbase"
        | "baseflood"
        | "bobthebuilder"
        | "damagebase"
        | "decontaminate"
        | "fastbuild"
        | "fastgrow"
        | "fasthatch"
        | "fastscan"
        | "filterfast"
        | "filtersalt"
        | "filterwater"
        | "fixleaks"
        | "flood"
        | "lock"
        | "magic"
        | "noblueprints"
        | "nocost"
        | "noenergy"
        | "nopressure"
        | "rebuildbase"
        | "unlock"
        | "unlockall"
        | "unlockallbuildables"
        | "unlockdoors"
        | "unlockforced" => "Building",
        // Story goals, PDA, radio and scripted events.
        "countdownship"
        | "cureplayergoaltrigger"
        | "ency"
        | "explodeforce"
        | "explodeship"
        | "forcerocketready"
        | "goal"
        | "hellofish"
        | "newsfeed"
        | "newsfeedreset"
        | "notificationadd"
        | "notificationlist"
        | "notificationremove"
        | "ongoal"
        | "pdaintro"
        | "pdalog"
        | "playsunbeamfx"
        | "precursorgunaim"
        | "pulseradio"
        | "resetachievements"
        | "restoreship"
        | "schedule"
        | "startsunbeamstoryevent"
        | "subtitles"
        | "sunbeamcountdownstart" => "Story",
        // Vehicles and submarines.
        "attacksub" | "autopilot" | "autopilotstop" | "crush" | "damagesub" | "destroycyclops"
        | "restorecyclops" | "vfx" => "Vehicles",
        // Time, creatures, terrain and the wider world.
        "cure"
        | "day"
        | "daynight"
        | "daynightspeed"
        | "debugcreatures"
        | "dbc"
        | "debugstartmap"
        | "dig"
        | "entreset"
        | "entityslot"
        | "erupt"
        | "gamereset"
        | "killent"
        | "lavashell"
        | "lldetach"
        | "lootgrid"
        | "lootprobability"
        | "night"
        | "printbiome"
        | "savestartmap"
        | "schoolfishai"
        | "schoolfishrepulsedbyplayer"
        | "schoolfishrepulsor"
        | "seeall"
        | "setwpcage"
        | "showresources"
        | "speed" => "World",
        // Camera and rendering.
        "cambob"
        | "camerabobbing"
        | "camshake"
        | "dblit"
        | "debugrendermode"
        | "debugrt"
        | "debugspriteasset"
        | "farplane"
        | "fog"
        | "fov"
        | "limitshadows"
        | "nearplane"
        | "nobloom"
        | "noshadows"
        | "overdraw"
        | "shaderkw"
        | "togglewaterfrustumcull"
        | "togglewatershadowcast"
        | "togglewatershadowrecieve"
        | "viewmodels" => "Camera",
        // Debug overlays, profiling, logging and engine toggles.
        "abflip"
        | "animculloff"
        | "animstat"
        | "bubbles"
        | "buoyoff"
        | "buoyon"
        | "clearhistory"
        | "collect"
        | "commands"
        | "dbbf"
        | "dbregion"
        | "dbslots"
        | "dcstats"
        | "debuginput"
        | "debuginputhandlerstack"
        | "debugmusic"
        | "debugquickslots"
        | "debugsound"
        | "developermode"
        | "disablepoolpurge"
        | "drones"
        | "dummy"
        | "dumpgameobjectpool"
        | "ecoevent"
        | "ecostats"
        | "enablepoolpurge"
        | "endsession"
        | "entstats"
        | "evdb"
        | "evprof"
        | "fps"
        | "gcc"
        | "input2json"
        | "inputoverrides2json"
        | "language"
        | "listambience"
        | "listmusic"
        | "nohints"
        | "nobubbles"
        | "octrees"
        | "osgui"
        | "pcannon"
        | "perf"
        | "photoprofile"
        | "phototour"
        | "rbdist"
        | "rebuild"
        | "recordtour"
        | "region"
        | "resstats"
        | "rib"
        | "rigids"
        | "spark"
        | "spawnperf"
        | "stopphototour"
        | "stoprecording"
        | "stopwatch"
        | "target"
        | "targetframerate"
        | "techtype"
        | "testexception"
        | "togglefixedtimestep"
        | "tooltipdebug"
        | "trace"
        | "translationkey"
        | "tsgui"
        | "tsram"
        | "vranim"
        | "vsync" => "Debug",
        _ => "Other",
    }
}

/// Matching rows split into display groups, in group order, each
/// command appearing exactly once. Empty groups are omitted.
fn grouped_command_rows(commands: &[Command], rows: &[usize]) -> Vec<(&'static str, Vec<usize>)> {
    COMMAND_GROUPS
        .iter()
        .filter_map(|group| {
            let members: Vec<usize> = rows
                .iter()
                .copied()
                .filter(|index| command_group(&commands[*index].name) == *group)
                .collect();
            (!members.is_empty()).then_some((*group, members))
        })
        .collect()
}

fn range_label(range: (Option<f64>, Option<f64>)) -> String {
    fn number(value: f64) -> String {
        if value.fract() == 0.0 {
            format!("{}", value as i64)
        } else {
            format!("{value}")
        }
    }
    match range {
        (Some(low), Some(high)) => format!("{}–{}", number(low), number(high)),
        (Some(low), None) => format!("≥{}", number(low)),
        (None, Some(high)) => format!("≤{}", number(high)),
        (None, None) => String::new(),
    }
}

/// Values matching a value-list search, capped for rendering.
/// Returns the shown values and the total matching count, so a
/// large domain (TechType, BiomeType) never paints hundreds of
/// rows or overflows horizontally.
fn filtered_values<'a>(values: &'a [String], query: &str, cap: usize) -> (Vec<&'a String>, usize) {
    let query = query.trim().to_lowercase();
    let matching: Vec<&String> = values
        .iter()
        .filter(|value| query.is_empty() || value.to_lowercase().contains(&query))
        .collect();
    let total = matching.len();
    (matching.into_iter().take(cap).collect(), total)
}

/// Whether a command passes the Commands tool's unregistered
/// filters. Unregistered (unavailable) commands are hidden unless
/// "Show Unregistered" is on; "Show Only Unregistered" lists only
/// those commands.
fn command_visible(unavailable: bool, show_unregistered: bool, only_unregistered: bool) -> bool {
    if only_unregistered {
        unavailable
    } else if unavailable {
        show_unregistered
    } else {
        true
    }
}

/// Usage line built from a command's extracted parameters, for
/// imports that carry no usage text. Optional arguments are
/// bracketed; unknown names and types stay marked unknown.
fn synthesised_usage(command: &Command) -> String {
    let mut usage = command.name.clone();
    for parameter in &command.parameters {
        let name = if parameter.name.trim().is_empty() {
            "Unknown Argument"
        } else {
            parameter.name.trim()
        };
        let kind = if parameter.kind.trim().is_empty() {
            "Unknown Type"
        } else {
            parameter.kind.trim()
        };
        if parameter.optional {
            usage.push_str(&format!(" [{name}: {kind}]"));
        } else {
            usage.push_str(&format!(" <{name}: {kind}>"));
        }
    }
    usage
}

pub fn parse_commands(bytes: &[u8]) -> Result<(Vec<Command>, usize), String> {
    let mut file: CommandFile = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    crate::reference_cache::check_schema_version("commands.json", file.schema_version, 1)?;
    for command in &mut file.commands {
        for parameter in &mut command.parameters {
            if let Some(members) = parameter
                .domain
                .as_ref()
                .and_then(|domain| file.value_domains.get(domain))
            {
                for member in members {
                    if !parameter.values.contains(member) {
                        parameter.values.push(member.clone());
                    }
                }
            }
        }
    }
    Ok((file.commands, file.failures.len()))
}

impl Dashboard {
    fn load_commands(&mut self, root: &Path) {
        let path = root.join("commands.json");
        // Keyed by path, modification time and length, not path
        // alone: a Commands reimport replaces commands.json at the
        // same path, and the previous catalogue (without allowed
        // values, say) must not keep showing until a restart.
        let stamp = std::fs::metadata(&path)
            .map(|metadata| (path.clone(), metadata.modified().ok(), metadata.len()))
            .unwrap_or_else(|_| (path.clone(), None, 0));
        if self.commands_stamp.as_ref() == Some(&stamp) {
            return;
        }
        self.commands_stamp = Some(stamp);
        self.commands = match std::fs::read(&path) {
            Ok(bytes) => match parse_commands(&bytes) {
                Ok((commands, failures)) => {
                    self.commands_failures = failures;
                    commands
                }
                Err(error) => {
                    self.commands_error = Some(error);
                    self.commands_failures = 0;
                    Vec::new()
                }
            },
            Err(_) => {
                self.commands_failures = 0;
                Vec::new()
            }
        };
        if self.commands_error.is_some() && !self.commands.is_empty() {
            self.commands_error = None;
        }
    }

    pub fn commands_ui(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        action: &mut Option<Action>,
        show_only_unused_enabled: bool,
    ) {
        if !show_only_unused_enabled {
            self.clear_show_only_unregistered();
        }
        self.load_commands(root);
        if self.commands.is_empty() {
            if let Some(error) = &self.commands_error {
                ui.colored_label(RED(), error);
            }
            Self::import_hint(
                ui,
                "Import console commands from your game.",
                "command-rules",
                action,
            );
            return;
        }
        self.search(ui, "Search commands…");
        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(&mut self.show_unregistered_commands, "Show Unregistered")
                .changed()
                && !self.show_unregistered_commands
            {
                self.show_only_unregistered_commands = false;
            }
            if show_only_unused_enabled
                && ui
                    .checkbox(
                        &mut self.show_only_unregistered_commands,
                        "Show Only Unregistered",
                    )
                    .changed()
                && self.show_only_unregistered_commands
            {
                self.show_unregistered_commands = true;
            }
        });
        let query = crate::ui_polish::normalised_query(&self.search);
        let rows: Vec<usize> = self
            .commands
            .iter()
            .enumerate()
            .filter(|(_, command)| {
                command_visible(
                    command.unavailable.is_some(),
                    self.show_unregistered_commands,
                    self.show_only_unregistered_commands,
                ) && (query.is_empty()
                    || command.name.to_lowercase().contains(&query)
                    || command.usage.to_lowercase().contains(&query)
                    || command.parameters.iter().any(|p| {
                        p.name.to_lowercase().contains(&query)
                            || p.values.iter().any(|v| v.to_lowercase().contains(&query))
                    }))
            })
            .map(|(index, _)| index)
            .collect();
        ui.weak(format!(
            "{} matching commands of {} imported",
            rows.len(),
            self.commands.len()
        ));
        if self.commands_failures > 0 {
            ui.colored_label(
                RED(),
                format!(
                    "Incomplete import: {} command handlers could not be read",
                    self.commands_failures
                ),
            );
        }
        if !rows
            .iter()
            .any(|index| self.commands[*index].name == self.selected)
            && let Some(first) = rows.first()
        {
            self.selected = self.commands[*first].name.clone();
        }
        let auto_fit = crate::ui_polish::longest_text_width(
            ui,
            self.commands.iter().map(|command| command.name.as_str()),
        ) + ui.spacing().button_padding.x * 2.0
            + crate::ui_polish::SPACE_LG
            + crate::ui_polish::SCROLLBAR_INSET;
        crate::ui_polish::resizable_split_panel(ui, "tools-commands", auto_fit, |ui, side| {
            match side {
                crate::ui_polish::SplitSide::Left => {
                    crate::ui_polish::bounded_list_scroll(ui, "commands-list", None, |ui| {
                        for (group, members) in grouped_command_rows(&self.commands, &rows) {
                            let mut header = crate::ui_polish::collapsing_header(
                                ui,
                                &format!("{group} ({})", members.len()),
                            )
                            .id_salt(("commands-group", group))
                            .default_open(true);
                            if !query.is_empty() {
                                // Search matches stay visible even
                                // in a group the user collapsed.
                                header = header.open(Some(true));
                            }
                            header.show(ui, |ui| {
                                for index in &members {
                                    let command = &self.commands[*index];
                                    if crate::ui_polish::selectable_row(
                                        ui,
                                        self.selected == command.name,
                                        command.name.clone(),
                                        &command.usage,
                                    )
                                    .clicked()
                                    {
                                        self.selected = command.name.clone();
                                    }
                                }
                            });
                        }
                    });
                }
                crate::ui_polish::SplitSide::Right => {
                    crate::ui_polish::central_scroll(ui, "commands-detail", |ui| {
                        let Some(command) = self
                            .commands
                            .iter()
                            .find(|command| command.name == self.selected)
                            .cloned()
                        else {
                            ui.weak("No matching commands.");
                            return;
                        };
                        crate::ui_polish::heading(ui, &command.name);
                        if let Some(description) = command_description(&command.name) {
                            ui.label(description);
                        }
                        card(ui, |ui| {
                            // Usage is built from the extracted
                            // parameters, not read from the game.
                            let usage = if command.usage.trim().is_empty() {
                                synthesised_usage(&command)
                            } else {
                                command.usage.clone()
                            };
                            ui.label(RichText::new(&usage).color(ACCENT()));
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .button("Copy")
                                    .hover_text_once("Copy this command usage")
                                    .clicked()
                                {
                                    ui.ctx().copy_text(usage.clone());
                                }
                                badge(ui, "Synthesised Usage", GOLD()).hover_text_once(
                                    "Built from the extracted parameters, not read from the game",
                                );
                            });
                            if let Some(reason) = &command.unavailable {
                                badge(
                                    ui,
                                    match reason.as_str() {
                                        "not-registered" => "Not Registered",
                                        "no-handler" => "No Handler",
                                        _ => "Unavailable",
                                    },
                                    GOLD(),
                                );
                            }
                        });
                        if command.parameters.is_empty() {
                            ui.weak("No parameters.");
                        } else {
                            crate::ui_polish::collapsing_header(
                                ui,
                                &format!("Parameters ({})", command.parameters.len()),
                            )
                            .id_salt("commands-parameters")
                            .default_open(true)
                            .show(ui, |ui| {
                                for (index, parameter) in command.parameters.iter().enumerate() {
                                    ui.horizontal_wrapped(|ui| {
                                        if parameter.name.trim().is_empty() {
                                            badge(ui, "Unknown Argument", GOLD());
                                        } else {
                                            ui.label(&parameter.name);
                                        }
                                        if parameter.kind.trim().is_empty()
                                            || parameter.kind.eq_ignore_ascii_case("unknown")
                                        {
                                            badge(ui, "Unknown Type", GOLD());
                                        } else {
                                            badge(ui, &parameter.kind, ACCENT());
                                        }
                                        if parameter.optional {
                                            badge(ui, "Optional", GOLD());
                                        }
                                        if let Some(range) = parameter.range {
                                            let label = range_label(range);
                                            if !label.is_empty() {
                                                badge(ui, &label, ACCENT());
                                            }
                                        }
                                    });
                                    if !parameter.values.is_empty() {
                                        // Allowed values are a vertical
                                        // collapsible list under the
                                        // parameter, never a horizontal
                                        // badge row: large domains such
                                        // as TechType or BiomeType would
                                        // overflow the panel.
                                        let key = format!("{}:{index}", command.name);
                                        crate::ui_polish::collapsing_header(
                                            ui,
                                            &format!("Values ({})", parameter.values.len()),
                                        )
                                        .id_salt(("commands-values", &key))
                                        .show(ui, |ui| {
                                            let search = self
                                                .commands_value_search
                                                .entry(key.clone())
                                                .or_default();
                                            if parameter.values.len() > 24 {
                                                crate::ui_polish::search_field_secondary(
                                                    ui,
                                                    search,
                                                    "Search values…",
                                                );
                                            }
                                            let (shown, total) =
                                                filtered_values(&parameter.values, search, 200);
                                            for value in &shown {
                                                if ui
                                                    .selectable_label(false, value.as_str())
                                                    .hover_text_once("Copy this value")
                                                    .clicked()
                                                {
                                                    ui.ctx().copy_text((*value).clone());
                                                }
                                            }
                                            if total > shown.len() {
                                                ui.weak(format!("+{} more", total - shown.len()));
                                            }
                                            if total == 0 {
                                                ui.weak("No matching values.");
                                            }
                                        });
                                    }
                                }
                            });
                        }
                        if !command.sources.is_empty() {
                            crate::ui_polish::collapsing_header(ui, "Source")
                                .id_salt("commands-source")
                                .show(ui, |ui| {
                                    for source in &command.sources {
                                        ui.weak(source);
                                    }
                                });
                        }
                    });
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_parse_with_parameter_types() {
        let (commands, failures) = parse_commands(
            br#"{"schema_version":1,"value_domains":{"Example.Mode":["Off","On"]},"commands":[{"name":"give","usage":"give <Tech Type: Text>","parameters":[{"name":"Tech Type","type":"Text","optional":false,"values":["all"],"range":[0,10],"domain":"Example.Mode"}],"sources":["Example.OnConsoleCommand_give"],"unavailable":"not-registered"}],"failures":[{"type":"Broken"}]}"#,
        )
        .unwrap();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].parameters[0].kind, "Text");
        assert_eq!(failures, 1);
        assert_eq!(commands[0].parameters[0].values, ["all", "Off", "On"]);
        assert_eq!(
            commands[0].parameters[0].range,
            Some((Some(0.0), Some(10.0)))
        );
        assert_eq!(range_label((None, Some(10000.0))), "≤10000");
        assert_eq!(commands[0].unavailable.as_deref(), Some("not-registered"));
    }

    #[test]
    fn command_values_filter_and_cap_without_overflow() {
        let values: Vec<String> = (0..793).map(|i| format!("TechType{i}")).collect();
        let (shown, total) = filtered_values(&values, "", 200);
        assert_eq!(shown.len(), 200);
        assert_eq!(total, 793);
        let (shown, total) = filtered_values(&values, "techtype79", 200);
        assert_eq!(total, 4);
        assert_eq!(shown.len(), 4);
        let (_, total) = filtered_values(&values, "missing", 200);
        assert_eq!(total, 0);
        // Guardrail: allowed values render as a collapsible
        // vertical list, never as horizontal badges.
        let source = include_str!("commands.rs");
        assert!(source.contains("Values ({})"));
        assert!(!source.contains(concat!("badge(ui, ", "value")));
    }

    #[test]
    fn command_descriptions_cover_all_commands() {
        let descriptions: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../../docs/command-descriptions.json")).unwrap();
        assert_eq!(descriptions.len(), 248);
        assert!(descriptions.values().all(|value| !value.trim().is_empty()));
        assert!(command_description("biome").is_some());
        assert!(command_description("BIOME").is_some());
    }

    #[test]
    fn commands_reload_when_reimport_replaces_the_file() {
        let root =
            std::env::temp_dir().join(format!("atlas-commands-reload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let old = br#"{"schema_version":1,"commands":[{"name":"give","usage":"give <TechType: TechType>","parameters":[{"name":"TechType","type":"TechType","optional":false}],"sources":[]}],"failures":[]}"#;
        std::fs::write(root.join("commands.json"), old).unwrap();
        let mut dashboard = Dashboard::default();
        dashboard.load_commands(&root);
        assert!(dashboard.commands[0].parameters[0].values.is_empty());
        // A Commands reimport replaces commands.json at the same
        // path, now with the TechType value domain.
        let new = br#"{"schema_version":1,"value_domains":{"TechType":["Titanium","Copper"]},"commands":[{"name":"give","usage":"give <TechType: TechType>","parameters":[{"name":"TechType","type":"TechType","optional":false,"domain":"TechType"}],"sources":[]}],"failures":[]}"#;
        std::fs::write(root.join("commands.json"), new).unwrap();
        dashboard.load_commands(&root);
        assert_eq!(
            dashboard.commands[0].parameters[0].values,
            ["Titanium", "Copper"]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unregistered_commands_hidden_until_shown_in_tool() {
        // Default: registered shown, unregistered hidden.
        assert!(command_visible(false, false, false));
        assert!(!command_visible(true, false, false));
        // Show Unregistered: both shown.
        assert!(command_visible(false, true, false));
        assert!(command_visible(true, true, false));
        // Show Only Unregistered: only unregistered shown.
        assert!(!command_visible(false, true, true));
        assert!(command_visible(true, true, true));
        // Guardrail: the filters live in the Commands tool, and
        // the only-unregistered checkbox is gated by the debug
        // Show Only Unused option, not a Settings control.
        let source = include_str!("commands.rs");
        assert!(source.contains("\"Show Unregistered\""));
        assert!(source.contains("\"Show Only Unregistered\""));
        assert!(source.contains("if show_only_unused_enabled"));
        let app = include_str!("../app.rs");
        assert!(!app.contains("\"Unregistered Commands\""));
    }

    #[test]
    fn commands_grouped_with_unknown_in_other() {
        // Every described command has a real group; extra or
        // undocumented imported commands fall into Other.
        let descriptions: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../../docs/command-descriptions.json")).unwrap();
        for name in descriptions.keys() {
            assert_ne!(command_group(name), "Other", "{name} ungrouped");
        }
        assert_eq!(command_group("biome"), "Travel");
        assert_eq!(command_group("goto"), "Travel");
        assert_eq!(command_group("item"), "Items");
        assert_eq!(command_group("some-mod-command"), "Other");
        // Grouped rows keep group order and list each matching
        // command exactly once.
        let commands: Vec<Command> = ["item", "biome", "some-mod-command", "goto"]
            .iter()
            .map(|name| Command {
                name: name.to_string(),
                ..Command::default()
            })
            .collect();
        let grouped = grouped_command_rows(&commands, &[0, 1, 2, 3]);
        assert_eq!(
            grouped
                .iter()
                .map(|(group, members)| (*group, members.len()))
                .collect::<Vec<_>>(),
            [("Travel", 2), ("Items", 1), ("Other", 1)]
        );
        let mut listed: Vec<usize> = grouped
            .iter()
            .flat_map(|(_, members)| members.iter().copied())
            .collect();
        listed.sort_unstable();
        assert_eq!(listed, [0, 1, 2, 3]);
    }
}
