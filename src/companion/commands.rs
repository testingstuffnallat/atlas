//! Console commands extracted from the selected game's handlers.
use super::*;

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
        if self.commands_path.as_deref() == Some(path.as_path()) {
            return;
        }
        self.commands_path = Some(path.clone());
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
    ) {
        self.load_commands(root);
        if self.commands.is_empty() {
            if let Some(error) = &self.commands_error {
                ui.colored_label(RED(), error);
            }
            Self::import_hint(
                ui,
                "Import console commands from your game.",
                "planning",
                action,
            );
            return;
        }
        self.search(ui, "Search commands…");
        let query = crate::ui_polish::normalised_query(&self.search);
        let rows: Vec<usize> = self
            .commands
            .iter()
            .enumerate()
            .filter(|(_, command)| {
                query.is_empty()
                    || command.name.to_lowercase().contains(&query)
                    || command.usage.to_lowercase().contains(&query)
                    || command.parameters.iter().any(|p| {
                        p.name.to_lowercase().contains(&query)
                            || p.values.iter().any(|v| v.to_lowercase().contains(&query))
                    })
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
                        for index in &rows {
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
                    card(ui, |ui| {
                        ui.label(RichText::new(&command.usage).color(ACCENT()));
                        if ui.button("Copy").clicked() {
                            ui.ctx().copy_text(command.usage.clone());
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
                            for parameter in &command.parameters {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(&parameter.name);
                                    badge(ui, &parameter.kind, ACCENT());
                                    if parameter.optional {
                                        badge(ui, "Optional", GOLD());
                                    }
                                    if let Some(range) = parameter.range {
                                        let label = range_label(range);
                                        if !label.is_empty() {
                                            badge(ui, &label, ACCENT());
                                        }
                                    }
                                    for value in parameter.values.iter().take(24) {
                                        badge(ui, value, ACCENT());
                                    }
                                    if parameter.values.len() > 24 {
                                        badge(
                                            ui,
                                            &format!("+{} more", parameter.values.len() - 24),
                                            ACCENT(),
                                        );
                                    }
                                });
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
}
