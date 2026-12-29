use loco_rs::prelude::*;

use crate::patches::{self, Phase};

fn arg(vars: &task::Vars, key: &str) -> Option<String> {
    vars.cli_arg(key).ok().map(str::to_string)
}

fn err(message: impl Into<String>) -> Error {
    Error::string(&message.into())
}

/// `patches:run`: execute pending patches from a `patches.txt` (Frappe's
/// migrate-time patch phase). Bodies: `Patch` Server Scripts for dotted
/// lines, JS snippets for `execute:` lines. Results land in Patch Log.
pub struct PatchesRun;

#[async_trait]
impl Task for PatchesRun {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "patches:run".to_string(),
            detail: "Run pending patches from a patches.txt (INI [pre_model_sync]/[post_model_sync] or legacy flat list; `execute:` lines run as JS, dotted lines run the Patch Server Script of that method_name). Progress is tracked in Patch Log; executed patches never re-run. Vars: file:<path> (default: $DOKTYPE_PATCHES_FILE, ./patches.d/*.txt, or ./patches.txt; a directory runs all its *.txt in filename order), skip_failing:1 (log failures as skipped and continue), rollback:1 (snapshot DB files first, restore them if the run fails), type:pre_model_sync|post_model_sync.\nUsage:\ncargo run task patches:run file:patches.txt skip_failing:1".to_string(),
        }
    }

    async fn run(&self, app_context: &AppContext, vars: &task::Vars) -> Result<()> {
        crate::initializers::doctype::ensure_registry(app_context).await?;
        crate::scripts::reload(app_context).await?;

        let files = patches::resolve_patches_files(arg(vars, "file").as_deref());
        if files.is_empty() {
            return Err(err(
                "no patches.txt found (pass file:<path>, a directory of *.txt, or set DOKTYPE_PATCHES_FILE)",
            ));
        }
        let skip_failing = matches!(arg(vars, "skip_failing").as_deref(), Some("1" | "true"));
        let phase = match arg(vars, "type").as_deref() {
            None | Some("all") => None,
            Some(text) => Some(
                Phase::parse(text).ok_or_else(|| err(format!("unknown patch type '{text}'")))?,
            ),
        };
        let rollback = matches!(arg(vars, "rollback").as_deref(), Some("1" | "true"));
        let snapshot = if rollback {
            Some(
                patches::snapshot_db(app_context)
                    .await
                    .map_err(|e| err(format!("snapshot for rollback: {e}")))?,
            )
        } else {
            None
        };
        let outcome = patches::run_files(app_context, &files, skip_failing, phase).await;
        let report = match (outcome, &snapshot) {
            (Ok(report), _) => report,
            (Err(message), Some(dir)) => {
                let restored = patches::restore_db(app_context, dir);
                patches::cleanup_snapshot(dir);
                return Err(err(match restored {
                    Ok(()) => format!("{message} (rolled back to pre-run snapshot)"),
                    Err(restore_err) => {
                        format!("{message} (rollback restore ALSO failed: {restore_err})")
                    }
                }));
            }
            (Err(message), None) => return Err(err(message)),
        };
        if let Some(dir) = &snapshot {
            patches::cleanup_snapshot(dir);
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&report)
                .map_err(|e| err(format!("serialize report: {e}")))?
        );
        Ok(())
    }
}
