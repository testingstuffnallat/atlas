//! Incremental reference snapshots. Metadata, reads, validation and parsing run on a worker.
use eframe::egui;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime},
};
static NEXT: AtomicU64 = AtomicU64::new(1);
/// Gate an imported dataset's schema version. Version 0 (or an absent
/// field, which deserializes to 0) means "not imported yet" and is
/// allowed so the UI can offer the import; a version newer than this
/// build understands is rejected instead of being read as if its
/// fields still meant the same thing.
pub(crate) fn check_schema_version(
    dataset: &str,
    version: u32,
    supported: u32,
) -> Result<(), String> {
    if version > supported {
        Err(format!(
            "{dataset} uses schema version {version}, newer than this build supports ({supported}). Re-import it with this build or update Atlas."
        ))
    } else {
        Ok(())
    }
}
#[derive(Clone, PartialEq)]
struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}
type Build<T> = fn(&[Arc<Value>], &[u64]) -> Result<T, String>;
type Validate = fn(usize, &Value) -> Result<(), String>;
struct Loaded<T> {
    values: Vec<Arc<Value>>,
    stamps: Vec<Option<Stamp>>,
    revisions: Vec<u64>,
    data: Option<T>,
    error: Option<String>,
}
pub struct State<T> {
    pub data: Arc<T>,
    pub error: Option<String>,
    pub loading: bool,
    pub ready: bool,
}
pub struct Cache<T> {
    root: PathBuf,
    values: Vec<Arc<Value>>,
    stamps: Vec<Option<Stamp>>,
    revisions: Vec<u64>,
    data: Arc<T>,
    pending: Option<mpsc::Receiver<Loaded<T>>>,
    checked: Option<Instant>,
    error: Option<String>,
    ready: bool,
}
impl<T: Default> Default for Cache<T> {
    fn default() -> Self {
        Self {
            root: PathBuf::new(),
            values: vec![],
            stamps: vec![],
            revisions: vec![],
            data: Arc::new(T::default()),
            pending: None,
            checked: None,
            error: None,
            ready: false,
        }
    }
}
impl<T: Default + Send + 'static> Cache<T> {
    /// Request a fresh check after an import and discard any older in-flight result.
    pub fn invalidate(&mut self) {
        self.pending = None;
        self.checked = None;
    }
    pub fn get(
        &mut self,
        root: &Path,
        files: &'static [&'static str],
        ctx: &egui::Context,
        build: Build<T>,
        validate: Validate,
    ) -> State<T> {
        if self.root != root {
            *self = Self::default();
            self.root = root.to_path_buf();
        }
        if let Some(result) = crate::worker::poll(&mut self.pending) {
            match result {
                Ok(loaded) => {
                    self.values = loaded.values;
                    self.stamps = loaded.stamps;
                    self.revisions = loaded.revisions;
                    if let Some(data) = loaded.data {
                        self.data = Arc::new(data);
                    }
                    self.error = loaded.error;
                    self.ready = true;
                }
                Err(error) => {
                    self.error = Some(error.into());
                    self.ready = true;
                }
            }
        }
        if self.pending.is_none()
            && self
                .checked
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
        {
            self.checked = Some(Instant::now());
            let root = root.to_path_buf();
            let mut values = self.values.clone();
            let mut stamps = self.stamps.clone();
            let mut revisions = self.revisions.clone();
            let initial = !self.ready;
            values.resize_with(files.len(), || Arc::new(Value::Null));
            stamps.resize(files.len(), None);
            revisions.resize(files.len(), 0);
            self.pending = Some(crate::worker::spawn(ctx.clone(), move || {
                let mut changed = initial;
                let mut errors = vec![];
                for (i, name) in files.iter().enumerate() {
                    let path = root.join(name);
                    let result = (|| -> Result<(Option<Stamp>, Option<Value>), String> {
                        let metadata = match std::fs::metadata(&path) {
                            Ok(m) => Some(m),
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                            Err(e) => return Err(e.to_string()),
                        };
                        let stamp = metadata.as_ref().map(|m| Stamp {
                            modified: m.modified().ok(),
                            len: m.len(),
                        });
                        if !initial && stamp == stamps[i] {
                            return Ok((stamp, None));
                        }
                        if metadata
                            .as_ref()
                            .is_some_and(|m| m.len() > 64 * 1024 * 1024)
                        {
                            return Err("Reference file exceeds the 64 MB limit".into());
                        }
                        let value = if metadata.is_some() {
                            use std::io::Read;
                            let mut bytes = Vec::new();
                            std::fs::File::open(&path)
                                .map_err(|e| e.to_string())?
                                .take(64 * 1024 * 1024 + 1)
                                .read_to_end(&mut bytes)
                                .map_err(|e| e.to_string())?;
                            if bytes.len() > 64 * 1024 * 1024 {
                                return Err("Reference file exceeds the 64 MB limit".into());
                            }
                            serde_json::from_slice(&bytes).map_err(|e| e.to_string())?
                        } else {
                            Value::Null
                        };
                        validate(i, &value)?;
                        Ok((stamp, Some(value)))
                    })();
                    match result {
                        Ok((stamp, value)) => {
                            stamps[i] = stamp;
                            if let Some(value) = value {
                                values[i] = Arc::new(value);
                                revisions[i] = NEXT.fetch_add(1, Ordering::Relaxed);
                                changed = true;
                            }
                        }
                        Err(error) => errors.push(format!("{name}: {error}")),
                    }
                }
                let data = if changed {
                    match build(&values, &revisions) {
                        Ok(data) => Some(data),
                        Err(error) => {
                            errors.push(error);
                            None
                        }
                    }
                } else {
                    None
                };
                Loaded {
                    values,
                    stamps,
                    revisions,
                    data,
                    error: (!errors.is_empty()).then(|| errors.join("\n")),
                }
            }));
        }
        if self.pending.is_some() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        State {
            data: self.data.clone(),
            error: self.error.clone(),
            loading: self.pending.is_some(),
            ready: self.ready,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Records {
        a: Arc<Value>,
        b: Arc<Value>,
    }
    fn build(v: &[Arc<Value>], _: &[u64]) -> Result<Records, String> {
        Ok(Records {
            a: v[0].clone(),
            b: v[1].clone(),
        })
    }
    fn validate(_: usize, v: &Value) -> Result<(), String> {
        if v.is_null() || v.is_object() {
            Ok(())
        } else {
            Err("Expected an object".into())
        }
    }
    fn wait(cache: &mut Cache<Records>, root: &Path, ctx: &egui::Context) -> State<Records> {
        let started = Instant::now();
        let deadline = started + Duration::from_secs(30);
        loop {
            let state = cache.get(root, &["a.json", "b.json"], ctx, build, validate);
            if !state.loading {
                return state;
            }
            assert!(
                Instant::now() < deadline,
                "reference cache under {} did not finish after {:?}: ready={} loading={} error={:?}",
                root.display(),
                started.elapsed(),
                state.ready,
                state.loading,
                state.error
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    #[test]
    fn schema_version_gate_allows_absent_and_current_but_rejects_future() {
        assert!(check_schema_version("blueprint-rules.json", 0, 1).is_ok());
        assert!(check_schema_version("blueprint-rules.json", 1, 1).is_ok());
        let error = check_schema_version("blueprint-rules.json", 2, 1).unwrap_err();
        assert!(error.contains("blueprint-rules.json"), "{error}");
        assert!(error.contains("version 2"), "{error}");
    }
    #[test]
    fn refresh_is_incremental_and_invalid_files_keep_the_last_valid_value() {
        let root = crate::common::unique_test_dir("reference-cache");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.json"), r#"{"n":1}"#).unwrap();
        std::fs::write(root.join("b.json"), r#"{"n":2}"#).unwrap();
        let ctx = egui::Context::default();
        let mut cache = Cache::default();
        let first = wait(&mut cache, &root, &ctx);
        assert!(first.ready);
        std::fs::write(root.join("a.json"), r#"{"n":100}"#).unwrap();
        cache.checked = None;
        let second = wait(&mut cache, &root, &ctx);
        assert_eq!(second.data.a["n"], 100);
        assert!(Arc::ptr_eq(&first.data.b, &second.data.b));
        std::fs::write(root.join("a.json"), "broken").unwrap();
        cache.checked = None;
        let third = wait(&mut cache, &root, &ctx);
        assert!(third.error.is_some());
        assert_eq!(third.data.a["n"], 100);
        assert!(Arc::ptr_eq(&second.data, &third.data));
        std::fs::remove_dir_all(root).unwrap();
    }
}
