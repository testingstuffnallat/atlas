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
    /// Proven effective range from a clamp or guard in the handler;
    /// either bound may be open. Absent means no range is proven.
    #[serde(default)]
    pub range: Option<(Option<f64>, Option<f64>)>,
    /// Which range bounds are exclusive (a `value > 0` guard), as
    /// `[low_exclusive, high_exclusive]`.
    #[serde(default)]
    pub range_exclusive: Option<(bool, bool)>,
    /// Enum type whose members are this parameter's allowed values;
    /// resolved into `values` at parse time.
    #[serde(default)]
    pub domain: Option<String>,
}

#[derive(Clone, Default, serde::Deserialize)]
pub struct Command {
    pub name: String,
    /// Exact casing that reaches the handler, when it differs
    /// from the registered name. DevConsole lookup is
    /// case-insensitive but dispatch builds the handler method
    /// name from the typed casing verbatim.
    #[serde(default)]
    pub typed_name: Option<String>,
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

/// Command descriptions verified against handler code and game
/// data, kept in a separate repo file. Every description is
/// proven; none carries an assumption prefix.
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

/// Commands proven registered (or with registration code present)
/// but non-functional in the shipped game, with the reason. This
/// is a curated judgement list kept in a separate repo file, not
/// import behaviour: brokenness here comes from dead flags,
/// missing scenes and uncalled registration code, which import
/// must not heuristically decide.
fn command_broken_reason(name: &str) -> Option<&'static str> {
    static BROKEN: std::sync::OnceLock<std::collections::BTreeMap<String, String>> =
        std::sync::OnceLock::new();
    let broken = BROKEN.get_or_init(|| {
        serde_json::from_str(include_str!("../../docs/command-broken.json")).unwrap_or_default()
    });
    broken
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// Command groups in display order. Known commands are grouped by
/// what their handler actually does (audited against the corrected
/// descriptions); anything imported that is not listed here (extra
/// or undocumented commands from a modified install) falls into
/// Other rather than being hidden.
const COMMAND_GROUPS: [&str; 13] = [
    "Travel",
    "Items",
    "Player",
    "Building",
    "Story",
    "Vehicles",
    "World",
    "Camera",
    "Audio",
    "Performance",
    "System",
    "Debug",
    "Other",
];

pub(super) fn command_group(name: &str) -> &'static str {
    let name = name.to_ascii_lowercase();
    match name.as_str() {
        // Moving the player: teleporting, flying and respawning.
        "batch" | "biome" | "chunk" | "goto" | "gotofast" | "gotospam" | "gotostop"
        | "randomstart" | "spawnnearby" | "warp" | "warpforward" | "warpme" => "Travel",
        // Giving, spawning and managing items and inventory.
        "charge" | "clearinventory" | "create" | "eggs" | "equipment" | "firstuse" | "fishes"
        | "hatchingtime" | "item" | "madloot" | "niceloot" | "pendingitem" | "precursorkeys"
        | "randomloot" | "randomsupplyloot" | "resizestorage" | "resourcesfor" | "rotfood"
        | "seaglide" | "spawn" | "spawnloot" | "tools" => "Items",
        // Player state, movement, survival and game mode.
        "creative" | "damage" | "fastswim" | "fly" | "freedom" | "hardcore" | "infectionreveal"
        | "instagib" | "invisible" | "kill" | "nitrogen" | "nodamage" | "nosurvival" | "oxygen"
        | "radiation" | "resetmotormode" | "seal" | "shark" | "shotgun" | "sonic" | "survival"
        | "swimx" | "takedamage" => "Player",
        // Bases, building, crafting, blueprints and doors.
        "addlocked"
        | "autobuildbase"
        | "baseflood"
        | "bobthebuilder"
        | "damagebase"
        | "dbbf"
        | "fastbuild"
        | "fastgrow"
        | "fasthatch"
        | "fastscan"
        | "filterfast"
        | "filtersalt"
        | "filterwater"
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
        // Story goals, PDA, radio, Aurora/Sunbeam and scripted events.
        "countdownship"
        | "cureplayergoaltrigger"
        | "decontaminate"
        | "ency"
        | "explodeforce"
        | "explodeship"
        | "fixleaks"
        | "forcerocketready"
        | "goal"
        | "hellofish"
        | "notificationadd"
        | "notificationlist"
        | "notificationremove"
        | "ongoal"
        | "pdaintro"
        | "pdalog"
        | "playerinfection"
        | "playsunbeamfx"
        | "precursorgunaim"
        | "pulseradio"
        | "restoreship"
        | "startsunbeamstoryevent"
        | "sunbeamcountdownstart" => "Story",
        // Vehicles, submarines and their upgrade modules.
        "attacksub" | "autopilot" | "autopilotstop" | "crush" | "cyclopsupgrades" | "damagesub"
        | "destroycyclops" | "exosuitarms" | "exosuitupgrades" | "restorecyclops"
        | "seamothupgrades" | "vehicleupgrades" => "Vehicles",
        // Time, creatures, terrain, physics and the wider world.
        "buoyoff"
        | "buoyon"
        | "cure"
        | "day"
        | "daynight"
        | "daynightspeed"
        | "dig"
        | "drones"
        | "dummy"
        | "entreset"
        | "erupt"
        | "gamereset"
        | "infect"
        | "killent"
        | "lavashell"
        | "lldetach"
        | "night"
        | "pcannon"
        | "scene"
        | "schoolfishai"
        | "schoolfishrepulsedbyplayer"
        | "schoolfishrepulsor"
        | "setwpcage"
        | "speed"
        | "sub" => "World",
        // Camera, rendering, effects and photo tours.
        "bubbles"
        | "cambob"
        | "camerabobbing"
        | "camshake"
        | "dblit"
        | "debugrendermode"
        | "debugrt"
        | "debugspriteasset"
        | "farplane"
        | "fog"
        | "fov"
        | "freecam"
        | "ghost"
        | "limitshadows"
        | "nearplane"
        | "nobloom"
        | "nobubbles"
        | "noshadows"
        | "overdraw"
        | "phototour"
        | "recordtour"
        | "shaderkw"
        | "stopphototour"
        | "stoprecording"
        | "togglewaterfrustumcull"
        | "togglewatershadowcast"
        | "togglewatershadowrecieve"
        | "vfx" => "Camera",
        // Music, ambience, sound debugging and subtitles.
        "debugmusic" | "debugsound" | "listambience" | "listmusic" | "subtitles" => "Audio",
        // Profiling, frame rate, memory and performance statistics.
        "abflip"
        | "animculloff"
        | "animstat"
        | "collect"
        | "dcstats"
        | "fps"
        | "gcc"
        | "octrees"
        | "perf"
        | "photoprofile"
        | "rbdist"
        | "resstats"
        | "rigids"
        | "spawnperf"
        | "stopwatch"
        | "targetframerate"
        | "togglefixedtimestep"
        | "tsram"
        | "vsync" => "Performance",
        // Console, input, language, platform and engine system toggles.
        "clearhistory"
        | "commands"
        | "developermode"
        | "disablepoolpurge"
        | "dumpgameobjectpool"
        | "enablepoolpurge"
        | "endsession"
        | "input2json"
        | "inputoverrides2json"
        | "language"
        | "newsfeed"
        | "newsfeedreset"
        | "resetachievements"
        | "rib"
        | "techtype"
        | "testexception"
        | "translationkey"
        | "vranim" => "System",
        // Debug overlays, logging, tests and developer visualisations.
        "dbc"
        | "dbregion"
        | "dbslots"
        | "debugcreatures"
        | "debuginput"
        | "debuginputhandlerstack"
        | "debugquickslots"
        | "debugstartmap"
        | "ecoevent"
        | "ecostats"
        | "entityslot"
        | "entstats"
        | "evdb"
        | "evprof"
        | "interpolate"
        | "logpendingitems"
        | "lootgrid"
        | "lootprobability"
        | "nohints"
        | "osgui"
        | "printbiome"
        | "rebuild"
        | "region"
        | "sandbox"
        | "savestartmap"
        | "schedule"
        | "seeall"
        | "showresources"
        | "sizeref"
        | "spark"
        | "target"
        | "tooltipdebug"
        | "trace"
        | "tsgui"
        | "viewmodels" => "Debug",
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

fn range_label(range: (Option<f64>, Option<f64>), exclusive: Option<(bool, bool)>) -> String {
    fn number(value: f64) -> String {
        if value.fract() == 0.0 {
            format!("{}", value as i64)
        } else {
            format!("{value}")
        }
    }
    let (low_exclusive, high_exclusive) = exclusive.unwrap_or((false, false));
    match range {
        (Some(low), Some(high)) => format!("{}–{}", number(low), number(high)),
        (Some(low), None) if low_exclusive => format!(">{}", number(low)),
        (Some(low), None) => format!("≥{}", number(low)),
        (None, Some(high)) if high_exclusive => format!("<{}", number(high)),
        (None, Some(high)) => format!("≤{}", number(high)),
        (None, None) => String::new(),
    }
}

/// Every value matching a value-list search. Values lists are
/// never capped: the detail panel scrolls, and hiding accepted
/// values behind a "+N more" row makes them undiscoverable
/// without guessing a search term.
fn filtered_values<'a>(values: &'a [String], query: &str) -> Vec<&'a String> {
    let query = query.trim().to_lowercase();
    values
        .iter()
        .filter(|value| query.is_empty() || value.to_lowercase().contains(&query))
        .collect()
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
    let mut usage = command
        .typed_name
        .clone()
        .unwrap_or_else(|| command.name.clone());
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
    pub(super) fn load_commands(&mut self, root: &Path) {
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
        ui.weak(
            "Type command names in the exact casing shown. Other casing can silently do nothing while still counting as console use; arguments are lowercased unless the command keeps argument case.",
        );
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
                    // Virtualised grouped list: only visible
                    // headers/rows are laid out (Events pattern).
                    enum Row {
                        Header(&'static str, usize, bool),
                        Command(usize, &'static str, bool),
                    }
                    let searching = !query.is_empty();
                    let mut flat: Vec<Row> = Vec::new();
                    for (group, members) in grouped_command_rows(&self.commands, &rows) {
                        let open = searching || !self.commands_closed_groups.contains(group);
                        flat.push(Row::Header(group, members.len(), open));
                        // Closed groups keep rows for shrink animation.
                        flat.extend(
                            members
                                .into_iter()
                                .map(|index| Row::Command(index, group, open)),
                        );
                    }
                    let content_width =
                        (ui.available_width() - crate::ui_polish::SCROLLBAR_INSET).max(24.0);
                    let identity: Vec<(u8, String, usize, bool)> = flat
                        .iter()
                        .map(|row| match row {
                            Row::Header(group, count, open) => {
                                (0, group.to_string(), *count, *open)
                            }
                            Row::Command(index, ..) => {
                                (1, self.commands[*index].name.clone(), *index, false)
                            }
                        })
                        .collect();
                    let commands = &self.commands;
                    let heights = self.commands_heights.get(ui, content_width, identity, || {
                        flat.iter()
                            .map(|row| match row {
                                Row::Header(group, count, _) => {
                                    crate::ui_polish::group_header_height(
                                        ui,
                                        group,
                                        *count,
                                        content_width,
                                    )
                                }
                                Row::Command(index, ..) => crate::ui_polish::text_list_row_height(
                                    ui,
                                    commands[*index].name.clone(),
                                    (content_width - crate::ui_polish::COLLAPSING_INDENT).max(24.0),
                                    None,
                                ),
                            })
                            .collect()
                    });
                    let spacing_y = ui.spacing().item_spacing.y;
                    let heights: Vec<f32> = flat
                        .iter()
                        .zip(heights.iter())
                        .map(|(row, base)| match row {
                            Row::Command(_, group, open) => {
                                crate::ui_polish::animated_group_row_height(
                                    *base,
                                    crate::ui_polish::group_openness(
                                        ui,
                                        ("commands-group", group),
                                        *open,
                                    ),
                                    spacing_y,
                                )
                            }
                            Row::Header(..) => *base,
                        })
                        .collect();
                    crate::ui_polish::bounded_variable_virtual_list_scroll(
                        ui,
                        "commands-list",
                        &heights,
                        |ui, range| {
                            for row_index in range {
                                let height = heights[row_index];
                                crate::ui_polish::exact_height_row(
                                    ui,
                                    ("command-row", row_index),
                                    height,
                                    |ui| match &flat[row_index] {
                                        Row::Header(group, count, open) => {
                                            if crate::ui_polish::group_header_row(
                                                ui,
                                                ("commands-group", group),
                                                group,
                                                *count,
                                                *open,
                                            ) && !searching
                                            {
                                                if *open {
                                                    self.commands_closed_groups
                                                        .insert(group.to_string());
                                                } else {
                                                    self.commands_closed_groups.remove(*group);
                                                }
                                            }
                                        }
                                        Row::Command(index, ..) => {
                                            let command = &self.commands[*index];
                                            ui.horizontal_top(|ui| {
                                                ui.add_space(crate::ui_polish::COLLAPSING_INDENT);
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
                                            });
                                        }
                                    },
                                );
                            }
                        },
                    );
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
                        if let Some(typed) = &command.typed_name
                            && typed != &command.name
                        {
                            ui.colored_label(GOLD(), format!("Type Exactly: {typed}"));
                        }
                        if let Some(description) = command_description(&command.name) {
                            ui.label(description);
                        }
                        card(ui, |ui| {
                            // Usage is built from the extracted
                            // parameters, not read from the game.
                            let usage = if command.usage.trim().is_empty() {
                                synthesised_usage(&command)
                            } else if let Some(typed) = &command.typed_name {
                                // Older imports built usage from
                                // the registered spelling; swap in
                                // the casing that actually works.
                                match command.usage.split_once(' ') {
                                    Some((_, rest)) => format!("{typed} {rest}"),
                                    None => typed.clone(),
                                }
                            } else {
                                command.usage.clone()
                            };
                            ui.label(RichText::new(&usage).color(crate::ui_polish::ACCENT_TEXT()));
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
                            let typed = command.name.to_lowercase();
                            if typed != command.name {
                                badge(ui, &format!("Type As: {typed}"), GOLD()).hover_text_once(
                                    "The registered casing does nothing when typed",
                                );
                            }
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
                            } else if let Some(reason) = command_broken_reason(&command.name) {
                                crate::ui_polish::badge_hover(ui, "Broken", RED(), reason);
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
                                            let label =
                                                range_label(range, parameter.range_exclusive);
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
                                            let shown = filtered_values(&parameter.values, search);
                                            for value in &shown {
                                                if ui
                                                    .selectable_label(false, value.as_str())
                                                    .hover_text_once("Copy this value")
                                                    .clicked()
                                                {
                                                    ui.ctx().copy_text((*value).clone());
                                                }
                                            }
                                            if shown.is_empty() {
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
        assert_eq!(range_label((None, Some(10000.0)), None), "≤10000");
        assert_eq!(range_label((Some(0.0), None), Some((true, false))), ">0");
        assert_eq!(range_label((Some(1.0), None), None), "≥1");
        assert_eq!(commands[0].unavailable.as_deref(), Some("not-registered"));
    }

    #[test]
    fn command_values_filter_without_any_cap() {
        let values: Vec<String> = (0..793).map(|i| format!("TechType{i}")).collect();
        let shown = filtered_values(&values, "");
        assert_eq!(shown.len(), 793);
        assert_eq!(
            shown.last().map(|value| value.as_str()),
            Some("TechType792")
        );
        let shown = filtered_values(&values, "techtype79");
        assert_eq!(shown.len(), 4);
        assert!(filtered_values(&values, "missing").is_empty());
        // Guardrail: allowed values render as a collapsible
        // vertical list, never as horizontal badges, and no
        // rendering cap hides values behind a "+N more" row.
        let source = include_str!("commands.rs");
        assert!(source.contains("Values ({})"));
        assert!(!source.contains(concat!("badge(ui, ", "value")));
        assert!(!source.contains(concat!("+{} ", "more")));
        assert!(!source.contains(concat!("take(", "cap)")));
    }

    #[test]
    fn command_descriptions_cover_all_commands() {
        let descriptions: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../../docs/command-descriptions.json")).unwrap();
        assert_eq!(descriptions.len(), 248);
        assert!(descriptions.values().all(|value| !value.trim().is_empty()));
        // Guardrail: every description is proven from game code
        // or data; none may carry an Assumed: prefix.
        assert!(
            descriptions
                .values()
                .all(|value| !value.starts_with("Assumed:"))
        );
        assert!(command_description("biome").is_some());
        assert!(command_description("BIOME").is_some());
    }

    #[test]
    fn broken_commands_are_curated_and_disjoint_from_unavailable() {
        // Guardrail: Broken is a curated list, so every entry
        // must be a described command with a reason, the list
        // must stay exactly the audited ten, and none may also
        // be classified unavailable (Not Registered / No
        // Handler) — the badges are mutually exclusive.
        let broken: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../../docs/command-broken.json")).unwrap();
        assert_eq!(broken.len(), 10);
        assert!(broken.values().all(|value| !value.trim().is_empty()));
        for name in broken.keys() {
            let description = command_description(name).expect("broken command described");
            assert!(
                description.contains("Does nothing") || description.contains("no effect"),
                "{name} description must state it has no effect: {description}"
            );
            assert!(command_broken_reason(name).is_some());
        }
        assert!(command_broken_reason("SANDBOX").is_some());
        assert!(command_broken_reason("biome").is_none());
        let unavailable = [
            "addlocked",
            "entityslot",
            "equipment",
            "fishes",
            "fov",
            "lock",
            "lootgrid",
            "lootprobability",
            "magic",
            "notificationadd",
            "notificationlist",
            "notificationremove",
            "pendingitem",
            "randomloot",
            "randomsupplyloot",
            "rbdist",
            "rebuild",
            "region",
            "resizestorage",
            "tsgui",
            "tsram",
            "unlockforced",
        ];
        for name in unavailable {
            assert!(command_broken_reason(name).is_none(), "{name} both");
        }
        // Guardrail: the detail pane shows the red Broken badge
        // with its reason on hover.
        let source = include_str!("commands.rs");
        assert!(source.contains("badge_hover(ui, \"Broken\", RED(), reason)"));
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
        // Regrouped from the corrected handler audit: hatchingtime
        // only gives items, sandbox is a broken dev scene-loader,
        // vehicle modules sit with Vehicles, and the former
        // 69-command Debug group is split by function.
        assert_eq!(command_group("hatchingtime"), "Items");
        assert_eq!(command_group("sandbox"), "Debug");
        assert_eq!(command_group("cyclopsupgrades"), "Vehicles");
        assert_eq!(command_group("freecam"), "Camera");
        assert_eq!(command_group("playerinfection"), "Story");
        assert_eq!(command_group("subtitles"), "Audio");
        assert_eq!(command_group("fps"), "Performance");
        assert_eq!(command_group("language"), "System");
        assert_eq!(command_group("some-mod-command"), "Other");
        // Exact group sizes for the 248 described commands.
        let mut counts = std::collections::BTreeMap::new();
        for name in descriptions.keys() {
            *counts.entry(command_group(name)).or_insert(0usize) += 1;
        }
        assert_eq!(
            COMMAND_GROUPS
                .iter()
                .map(|group| (*group, counts.get(group).copied().unwrap_or(0)))
                .collect::<Vec<_>>(),
            [
                ("Travel", 12),
                ("Items", 22),
                ("Player", 23),
                ("Building", 26),
                ("Story", 23),
                ("Vehicles", 12),
                ("World", 25),
                ("Camera", 28),
                ("Audio", 5),
                ("Performance", 19),
                ("System", 18),
                ("Debug", 35),
                ("Other", 0),
            ]
        );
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
