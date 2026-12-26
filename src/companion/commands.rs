//! Console commands extracted from the selected game's handlers.
use super::*;

#[derive(Clone, Default, serde::Deserialize)]
pub struct CommandParameter {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub optional: bool,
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
}

pub fn parse_commands(bytes: &[u8]) -> Result<(Vec<Command>, usize), String> {
    let file: CommandFile = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    crate::reference_cache::check_schema_version("commands.json", file.schema_version, 1)?;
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
                    || command
                        .parameters
                        .iter()
                        .any(|p| p.name.to_lowercase().contains(&query))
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
        let list_width = crate::ui_polish::list_split_width(ui);
        let height = ui.available_height();
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(list_width, height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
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
                },
            );
            ui.separator();
            ui.vertical(|ui| {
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
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_parse_with_parameter_types() {
        let (commands, failures) = parse_commands(
            br#"{"schema_version":1,"commands":[{"name":"give","usage":"give <Tech Type: Text>","parameters":[{"name":"Tech Type","type":"Text","optional":false}],"sources":["Example.OnConsoleCommand_give"]}],"failures":[{"type":"Broken"}]}"#,
        )
        .unwrap();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].parameters[0].kind, "Text");
        assert_eq!(failures, 1);
    }
}
