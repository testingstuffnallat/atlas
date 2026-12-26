//! Playback of media imported from the local game installation.
//!
//! The index is the authority for available tracks. Resolve each relative path under
//! the imported audio directory and reject traversal before opening a file.
use crate::ui_polish::HoverTextOnce as _;
use eframe::egui;
use rodio::{Decoder, OutputStream, OutputStreamBuilder, Sink, Source};
use serde::Deserialize;
use std::{
    fs::File,
    path::{Component, Path},
    time::Duration,
};

#[derive(Clone, Default, Deserialize)]
pub struct Track {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub kind: String,
    pub path: String,
    #[serde(default)]
    pub source_event: String,
    #[serde(default)]
    pub render_parameters: std::collections::BTreeMap<String, f64>,
}
pub struct Player {
    sink: Option<Sink>,
    stream: Option<OutputStream>,
    current: Option<String>,
    duration: Option<Duration>,
    volume: f32,
    error: Option<String>,
}
impl Default for Player {
    fn default() -> Self {
        Self {
            sink: None,
            stream: None,
            current: None,
            duration: None,
            volume: 0.65,
            error: None,
        }
    }
}
impl Player {
    pub fn stop(&mut self) {
        if let Some(sink) = self.sink.take() {
            sink.stop();
        }
        self.current = None;
        self.duration = None;
        self.error = None;
    }
    // Create playback resources on demand, allowing the rest of the app to run without an audio device.
    pub(crate) fn play(&mut self, root: &Path, track: &Track) -> Result<(), String> {
        self.stop();
        let decoder = decode(root, &track.path)?;
        let duration = decoder.total_duration();
        if self.stream.is_none() {
            let mut stream = OutputStreamBuilder::open_default_stream()
                .map_err(|e| format!("Cannot open audio output: {e}"))?;
            stream.log_on_drop(false);
            self.stream = Some(stream);
        }
        let sink = Sink::connect_new(self.stream.as_ref().unwrap().mixer());
        sink.set_volume(self.volume);
        sink.append(decoder);
        self.sink = Some(sink);
        self.current = Some(track.path.clone());
        self.duration = duration;
        Ok(())
    }
    pub fn ui(&mut self, ui: &mut egui::Ui, root: &Path, tracks: &[Track]) {
        if tracks.is_empty() {
            return;
        }
        ui.strong("Audio");
        let mut requested = None;
        for track in tracks {
            let active = self.current.as_deref() == Some(track.path.as_str());
            ui.push_id(&track.path, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let label = if track.label.is_empty() {
                        track.source_event.clone()
                    } else {
                        crate::format::track_label(&track.label)
                    };
                    ui.label(&label).hover_text_once(format!(
                        "{}{}",
                        track.source_event,
                        if track.render_parameters.is_empty() {
                            String::new()
                        } else {
                            format!("\nPreview parameters: {:?}", track.render_parameters)
                        }
                    ));
                    if !track.kind.is_empty() {
                        ui.weak(&track.kind);
                    }
                    if active && self.sink.as_ref().is_some_and(|s| !s.empty()) {
                        let paused = self.sink.as_ref().unwrap().is_paused();
                        if ui.button(if paused { "Resume" } else { "Pause" }).clicked() {
                            if paused {
                                self.sink.as_ref().unwrap().play();
                            } else {
                                self.sink.as_ref().unwrap().pause();
                            }
                        }
                        if ui.button("Stop").clicked() {
                            self.stop();
                        }
                    } else if ui.button("Play").clicked() {
                        requested = Some(track.clone());
                    }
                });
            });
        }
        if let Some(track) = requested {
            self.error = self.play(root, &track).err();
        }
        if let Some(sink) = &self.sink {
            let position = sink.get_pos().as_secs_f64();
            if let Some(duration) = self.duration {
                let mut seek = position.min(duration.as_secs_f64());
                let response = crate::ui_polish::slider(
                    ui,
                    egui::Slider::new(&mut seek, 0.0..=duration.as_secs_f64().max(0.001))
                        .show_value(false),
                    "",
                    "",
                );
                if response.changed()
                    && let Err(error) = sink.try_seek(Duration::from_secs_f64(seek))
                {
                    self.error = Some(format!("Cannot seek: {error}"));
                }
                ui.label(
                    egui::RichText::new(format!(
                        "{} / {}",
                        clock(position),
                        clock(duration.as_secs_f64())
                    ))
                    .small()
                    .weak(),
                );
            }
            if crate::ui_polish::slider(
                ui,
                egui::Slider::new(&mut self.volume, 0.0..=1.0).text("Volume"),
                "Volume",
                "1.00",
            )
            .changed()
            {
                sink.set_volume(self.volume);
            }
            if !sink.empty() {
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            }
        }
        if let Some(error) = &self.error {
            crate::ui_polish::error_label(ui, error);
        }
        ui.add_space(crate::ui_polish::SPACE_SM);
    }
}
fn clock(seconds: f64) -> String {
    let value = seconds.max(0.0) as u64;
    format!("{}:{:02}", value / 60, value % 60)
}
pub fn valid_relative(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(['\\', ':'])
        && Path::new(name)
            .components()
            .all(|p| matches!(p, Component::Normal(_)))
}
fn decode(root: &Path, name: &str) -> Result<Decoder<std::io::BufReader<File>>, String> {
    if !valid_relative(name) {
        return Err("Invalid imported audio path".into());
    }
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let path = root
        .join(name)
        .canonicalize()
        .map_err(|e| format!("Cannot open imported audio: {e}"))?;
    if !path.starts_with(&root) || !path.is_file() {
        return Err("Audio must be inside the imported data folder".into());
    }
    if !matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("wav" | "ogg")
    ) {
        return Err("Unsupported imported audio format".into());
    }
    if path.metadata().map_err(|e| e.to_string())?.len() > 512 * 1024 * 1024 {
        return Err("Imported audio file is too large".into());
    }
    Decoder::try_from(File::open(path).map_err(|e| e.to_string())?)
        .map_err(|e| format!("Cannot decode imported audio: {e}"))
}
#[cfg(test)]
mod tests {
    use super::*;
    fn wav() -> Vec<u8> {
        let data = [0_i16, 1000, -1000, 0].repeat(2000);
        let bytes = (data.len() * 2) as u32;
        let mut output = b"RIFF".to_vec();
        output.extend((36 + bytes).to_le_bytes());
        output.extend(b"WAVEfmt ");
        output.extend(16_u32.to_le_bytes());
        output.extend(1_u16.to_le_bytes());
        output.extend(1_u16.to_le_bytes());
        output.extend(8000_u32.to_le_bytes());
        output.extend(16000_u32.to_le_bytes());
        output.extend(2_u16.to_le_bytes());
        output.extend(16_u16.to_le_bytes());
        output.extend(b"data");
        output.extend(bytes.to_le_bytes());
        for value in data {
            output.extend(value.to_le_bytes());
        }
        output
    }
    #[test]
    fn changing_entry_clears_stale_playback_errors() {
        let mut player = Player {
            error: Some("Previous entry failed".into()),
            ..Default::default()
        };
        player.stop();
        assert!(player.error.is_none());
        assert!(player.current.is_none());
    }
    #[test]
    fn decoded_local_audio_has_samples_and_duration_and_cannot_escape() {
        let root = std::env::temp_dir().join(format!("atlas-player-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("sample.wav"), wav()).unwrap();
        let mut source = decode(&root, "sample.wav").unwrap();
        assert_eq!(source.channels(), 1);
        assert_eq!(source.sample_rate(), 8000);
        assert_eq!(source.total_duration(), Some(Duration::from_secs(1)));
        assert!(source.by_ref().take(16).any(|v| v != 0.0));
        assert!(decode(&root, "../sample.wav").is_err());
        assert!(decode(&root, "/tmp/sample.wav").is_err());
        std::fs::write(root.join("bad.wav"), b"invalid").unwrap();
        assert!(decode(&root, "bad.wav").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn real_imported_audio_decodes_and_output_controls_work_when_requested() {
        let Some(root) = std::env::var_os("ATLAS_TEST_DATA").map(std::path::PathBuf::from) else {
            return;
        };
        let Ok(files) = std::fs::read_dir(root.join("event-audio")) else {
            return;
        };
        let file = files
            .filter_map(Result::ok)
            .find(|f| f.path().extension().is_some_and(|e| e == "wav"))
            .unwrap();
        let relative = format!("event-audio/{}", file.file_name().to_string_lossy());
        let mut decoder = decode(&root, &relative).unwrap();
        assert!(decoder.total_duration().unwrap().as_secs_f64() > 0.0);
        assert!(decoder.by_ref().any(|sample| sample.abs() > 0.00001));
        if std::env::var_os("ATLAS_AUDIO_OUTPUT_TEST").is_some() {
            let mut player = Player {
                volume: 0.01,
                ..Default::default()
            };
            player
                .play(
                    &root,
                    &Track {
                        label: "Test".into(),
                        kind: "sound".into(),
                        path: relative,
                        source_event: String::new(),
                        ..Default::default()
                    },
                )
                .unwrap();
            std::thread::sleep(Duration::from_millis(100));
            let sink = player.sink.as_ref().unwrap();
            sink.pause();
            assert!(sink.is_paused());
            sink.try_seek(Duration::from_millis(500)).unwrap();
            sink.play();
            assert!(!sink.is_paused());
            player.stop();
            assert!(player.sink.is_none());
        }
    }
    #[test]
    fn idle_controls_do_not_require_an_audio_device() {
        let ctx = egui::Context::default();
        let mut player = Player::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                player.ui(
                    ui,
                    Path::new("/no-data"),
                    &[Track {
                        label: "Sample".into(),
                        kind: "voice".into(),
                        path: "sample.wav".into(),
                        source_event: String::new(),
                        ..Default::default()
                    }],
                )
            });
        });
        assert!(player.stream.is_none());
        player.stop();
    }
}
