//! Optional local AI control: standard MCP over stdio, attached to the live GUI.
mod capture;
mod protocol;
mod queries;
mod reports;
mod tools;
mod transport;
use crate::{app::DistributionApp, game_profile, storage};
use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub allow_changes: bool,
}
impl Config {
    pub fn load() -> Self {
        std::fs::read(crate::setup::app_dir().join("ai-control.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) {
        crate::persistence::save(&crate::setup::app_dir().join("ai-control.json"), self)
    }
}
/// Whether the active game's Settings → Unfinished → AI Control
/// (MCP) toggle is on. Read from that game's preferences, the same
/// file the GUI loads, so the CLI gate and the GUI gate agree.
pub fn unfinished_enabled() -> bool {
    std::fs::read(game_profile::state_dir().join("preferences.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .is_some_and(|p| p["unfinished"]["mcp"] == Value::Bool(true))
}
/// Apply the GUI launch flags `--enable-mcp` and
/// `--mcp-allow-changes`. MCP is unfinished: the flags only take
/// effect when the Unfinished toggle is already on, so a launch
/// flag can never switch AI control on behind hidden settings.
/// `--mcp-allow-changes` on its own changes nothing; it only
/// widens an `--enable-mcp` launch. Returns the config to save,
/// or `None` when the flags must be ignored.
pub fn apply_cli_flags(
    mut config: Config,
    enable: bool,
    allow_changes: bool,
    unfinished: bool,
) -> Option<Config> {
    if !enable || !unfinished {
        return None;
    }
    config.enabled = true;
    if allow_changes {
        config.allow_changes = true;
    }
    Some(config)
}
pub fn stdio() -> Result<(), String> {
    protocol::stdio()
}
pub struct Application {
    inner: DistributionApp,
    service: Option<transport::Service>,
    error: Option<String>,
    attempted: bool,
    captures: capture::Captures,
    reports: reports::Reports,
}
impl Application {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Self {
            inner: DistributionApp::new(cc),
            service: None,
            error: None,
            attempted: false,
            captures: Default::default(),
            reports: Default::default(),
        }
    }
}
impl eframe::App for Application {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.captures.poll(ctx);
        self.reports.poll(ctx);
        if self.inner.ai_control.enabled && self.service.is_none() && !self.attempted {
            self.attempted = true;
            match transport::Service::start(ctx.clone()) {
                Ok(s) => {
                    self.service = Some(s);
                    self.error = None
                }
                Err(e) => self.error = Some(e),
            }
        } else if !self.inner.ai_control.enabled {
            self.service = None;
            self.attempted = false;
            self.error = None
        }
        if let Some(service) = &self.service {
            for _ in 0..8 {
                let Ok(request) = service.receiver.try_recv() else {
                    break;
                };
                let result = if std::time::Instant::now() >= request.deadline {
                    Err("Request expired before execution".into())
                } else {
                    tools::dispatch(
                        &mut self.inner,
                        ctx,
                        frame.gl().map(|g| g.as_ref()),
                        &request.method,
                        request.params,
                        &mut self.captures,
                        &mut self.reports,
                    )
                };
                let _ = request.reply.send(result);
            }
        }
        self.inner.ai_control_status = if let Some(error) = &self.error {
            error.clone()
        } else if self.service.is_some() {
            "Listening locally; MCP clients attach to this window.".into()
        } else {
            "Disabled".into()
        };
        self.inner.update(ctx, frame);
    }
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.service = None;
        self.inner.on_exit(gl)
    }
}
fn string<'a>(v: &'a Value, key: &str) -> Result<&'a str, String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && s.len() <= 1024)
        .ok_or_else(|| format!("{key} must be a nonempty string of at most 1024 characters"))
}
fn limit(v: &Value) -> usize {
    v["limit"].as_u64().unwrap_or(25).clamp(1, 100) as usize
}
fn expected_game(v: &Value) -> Result<(), String> {
    if string(v, "game")? != game_profile::active().id() {
        Err("Game changed: call atlas_status and retry using the active game".into())
    } else {
        Ok(())
    }
}
pub(crate) fn point(v: &Value) -> Result<[f32; 3], String> {
    let a = v
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or("Expected [x,y,z] world metres")?;
    let mut p = [0.; 3];
    for i in 0..3 {
        p[i] = a[i]
            .as_f64()
            .filter(|f| f.is_finite() && f.abs() <= 100000.)
            .ok_or("Invalid world coordinate")? as f32;
    }
    Ok(p)
}

#[cfg(test)]
mod cli_gate_tests {
    use super::*;
    #[test]
    fn cli_flags_cannot_bypass_unfinished_gate() {
        let off = Config::default();
        // Gate off: neither flag, alone or together, enables MCP.
        assert_eq!(apply_cli_flags(off, true, false, false), None);
        assert_eq!(apply_cli_flags(off, true, true, false), None);
        assert_eq!(apply_cli_flags(off, false, true, false), None);
        // Gate on: --enable-mcp enables, read-only by default.
        assert_eq!(
            apply_cli_flags(off, true, false, true),
            Some(Config {
                enabled: true,
                allow_changes: false
            })
        );
        assert_eq!(
            apply_cli_flags(off, true, true, true),
            Some(Config {
                enabled: true,
                allow_changes: true
            })
        );
        // Allow-changes alone never enables, even with the gate on.
        assert_eq!(apply_cli_flags(off, false, true, true), None);
        assert_eq!(apply_cli_flags(off, false, false, true), None);
    }
}
