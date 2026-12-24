use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use loco_rs::prelude::*;
use serde_json::{json, Value as Json};

use crate::app_bundle;

fn arg(vars: &task::Vars, key: &str) -> Option<String> {
    vars.cli_arg(key).ok().map(str::to_string)
}

fn err(message: impl Into<String>) -> Error {
    let message: String = message.into();
    Error::string(&message)
}

/// `app:export`: write every DocType + Server Script as a bundle — a single
/// JSON file when `to:` ends in `.json`, otherwise a directory bundle with
/// `manifest.json`, `doctypes/*.json`, `scripts/*.json`.
pub struct AppExport;

#[async_trait]
impl Task for AppExport {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "app:export".to_string(),
            detail: "Export an app bundle (all DocTypes + Server Scripts). `to:` ending in .json writes one bundle file; otherwise `to:` is a directory written as manifest.json + doctypes/ + scripts/.\nUsage:\ncargo run task app:export name:my-app version:1.0.0 to:dist/my-app".to_string(),
        }
    }

    async fn run(&self, app_context: &AppContext, vars: &task::Vars) -> Result<()> {
        let to = arg(vars, "to")
            .ok_or_else(|| err("to is mandatory (e.g. to:dist/my-app or to:bundle.json)"))?;
        let name = arg(vars, "name").unwrap_or_else(|| "app".to_string());
        let version = arg(vars, "version").unwrap_or_else(|| "0.1.0".to_string());
        let bundle = app_bundle::export_bundle(app_context, &name, &version, &[])
            .await
            .map_err(err)?;
        if to.ends_with(".json") {
            let text = serde_json::to_string_pretty(&bundle)
                .map_err(|e| err(format!("serialize: {e}")))?;
            std::fs::write(&to, format!("{text}\n"))
                .map_err(|e| err(format!("write {to}: {e}")))?;
            println!("bundle written to {to}");
        } else {
            app_bundle::write_bundle_dir(Path::new(&to), &bundle).map_err(err)?;
            println!("bundle directory written to {to}");
        }
        Ok(())
    }
}

/// `app:import`: import a bundle directory (or single `.json` bundle file).
pub struct AppImport;

#[async_trait]
impl Task for AppImport {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "app:import".to_string(),
            detail: "Import an app bundle from a directory (manifest.json + doctypes/ + scripts/) or a single bundle .json file. conflict: fail|skip|overwrite (default overwrite).\nUsage:\ncargo run task app:import from:examples/todo-app conflict:overwrite".to_string(),
        }
    }

    async fn run(&self, app_context: &AppContext, vars: &task::Vars) -> Result<()> {
        let from = arg(vars, "from")
            .ok_or_else(|| err("from is mandatory (e.g. from:examples/todo-app)"))?;
        let conflict = arg(vars, "conflict").unwrap_or_else(|| "overwrite".to_string());
        let path = Path::new(&from);
        let bundle = if path.is_dir() {
            app_bundle::read_bundle_dir(path)
        } else {
            app_bundle::read_bundle_file(path)
        }
        .map_err(err)?;
        let report = app_bundle::import_bundle(app_context, &bundle, &conflict)
            .await
            .map_err(err)?;
        println!(
            "{}",
            serde_json::to_string_pretty(&report)
                .map_err(|e| err(format!("serialize report: {e}")))?
        );
        Ok(())
    }
}

type Snapshot = BTreeMap<PathBuf, (u64, SystemTime)>;

fn snapshot(dir: &Path) -> Snapshot {
    let mut out = Snapshot::new();
    for path in app_bundle::walk_json_files(dir) {
        if let Ok(meta) = std::fs::metadata(&path) {
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            out.insert(path, (meta.len(), modified));
        }
    }
    out
}

async fn import_path(app_context: &AppContext, dir: &Path, changed: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(changed)
        .map_err(|err| format!("read {}: {err}", changed.display()))?;
    let value: Json =
        serde_json::from_str(&text).map_err(|err| format!("parse {}: {err}", changed.display()))?;
    let parent_name = changed
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();
    let stem = changed
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or("item")
        .to_string();
    let bundle = match parent_name.as_str() {
        "doctypes" => json!({
            "format": app_bundle::BUNDLE_FORMAT, "version": app_bundle::BUNDLE_VERSION,
            "manifest": {"name": stem, "version": "dev-watch"},
            "doctypes": [value], "scripts": []
        }),
        "scripts" => json!({
            "format": app_bundle::BUNDLE_FORMAT, "version": app_bundle::BUNDLE_VERSION,
            "manifest": {"name": stem, "version": "dev-watch"},
            "doctypes": [], "scripts": [value]
        }),
        _ => {
            let _ = dir;
            return Ok(());
        }
    };
    let report = app_bundle::import_bundle(app_context, &bundle, "overwrite").await?;
    let failed = report["failed"].as_array().map(|a| a.len()).unwrap_or(0);
    if failed > 0 {
        return Err(format!(
            "import of {} reported {failed} failure(s): {}",
            changed.display(),
            report["failed"]
        ));
    }
    Ok(())
}

/// `app:watch`: polling dev mode. Imports the bundle directory once, then
/// re-imports changed DocType/script JSON files as they change on disk
/// (1 s poll; manifest changes trigger a full re-import). Ctrl-C to stop.
pub struct AppWatch;

#[async_trait]
impl Task for AppWatch {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "app:watch".to_string(),
            detail: "Watch a bundle directory and hot-import changed DocType/script JSON files (1s polling). Starts with a full import. Ctrl-C stops.\nUsage:\ncargo run task app:watch dir:examples/todo-app".to_string(),
        }
    }

    async fn run(&self, app_context: &AppContext, vars: &task::Vars) -> Result<()> {
        let dir_text =
            arg(vars, "dir").ok_or_else(|| err("dir is mandatory (e.g. dir:examples/todo-app)"))?;
        let dir = PathBuf::from(&dir_text);

        match app_bundle::read_bundle_dir(&dir) {
            Ok(bundle) => {
                match app_bundle::import_bundle(app_context, &bundle, "overwrite").await {
                    Ok(report) => println!("initial import: {}", report),
                    Err(e) => eprintln!("initial import failed: {e}"),
                }
            }
            Err(e) => eprintln!("initial bundle read failed: {e}"),
        }

        let mut current = snapshot(&dir);
        println!("watching {dir_text} (1s poll, Ctrl-C to stop)…");
        loop {
            tokio::select! {
                biased;
                _ = tokio::signal::ctrl_c() => {
                    println!("watch stopped");
                    break;
                }
                _ = tokio::time::sleep(Duration::from_secs(1)) => {
                    let next = snapshot(&dir);
                    let changed: Vec<PathBuf> = next
                        .iter()
                        .filter(|(path, state)| current.get(*path) != Some(*state))
                        .map(|(path, _)| path.clone())
                        .collect();
                    let removed: Vec<&PathBuf> = current
                        .keys()
                        .filter(|path| !next.contains_key(*path))
                        .collect();
                    if !changed.is_empty() || !removed.is_empty() {
                        println!("detected {} changed file(s)", changed.len());
                        let manifest_changed = changed.iter().chain(removed.iter().copied()).any(|p| {
                            p.file_name().is_some_and(|n| n == "manifest.json")
                        });
                        if manifest_changed {
                            match app_bundle::read_bundle_dir(&dir) {
                                Ok(bundle) => {
                                    match app_bundle::import_bundle(app_context, &bundle, "overwrite").await {
                                        Ok(report) => println!("full re-import: {}", report["doctypes"]),
                                        Err(e) => eprintln!("full re-import failed: {e}"),
                                    }
                                }
                                Err(e) => eprintln!("bundle read failed: {e}"),
                            }
                        } else {
                            for path in &changed {
                                if let Err(e) = import_path(app_context, &dir, path).await {
                                    eprintln!("import {} failed: {e}", path.display());
                                } else {
                                    println!("imported {}", path.display());
                                }
                            }
                        }
                    }
                    current = next;
                }
            }
        }
        Ok(())
    }
}
