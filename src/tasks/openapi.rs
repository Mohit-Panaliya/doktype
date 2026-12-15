use loco_rs::prelude::*;

use crate::openapi;

/// `openapi:export`: write the generated OpenAPI spec (and optionally the
/// TypeScript client) to files. Run against a booted app context, e.g.
/// `cargo run task openapi:export to:openapi.json ts:doktype-client.ts`.
pub struct OpenApiExport;

#[async_trait]
impl Task for OpenApiExport {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "openapi:export".to_string(),
            detail: "Generate the OpenAPI 3.1 spec from DocType metadata and write it to `to:` (default doktype-openapi.json). With `ts:` also write the generated TypeScript client there.\nUsage:\ncargo run task openapi:export to:openapi.json ts:doktype-client.ts".to_string(),
        }
    }

    async fn run(&self, app_context: &AppContext, vars: &task::Vars) -> Result<()> {
        let registry = crate::initializers::doctype::ensure_registry(app_context).await?;
        let spec = openapi::build_spec(&registry);

        let to = vars
            .cli_arg("to")
            .map(str::to_string)
            .unwrap_or_else(|_| "doktype-openapi.json".to_string());
        let text = serde_json::to_string_pretty(&spec)
            .map_err(|err| Error::string(&format!("serialize spec: {err}")))?;
        std::fs::write(&to, format!("{text}\n"))
            .map_err(|err| Error::string(&format!("write {to}: {err}")))?;
        println!("openapi spec written to {to} ({} DocTypes)", registry.len());

        if let Ok(ts_path) = vars.cli_arg("ts") {
            let ts = openapi::generate_ts_client(&spec);
            std::fs::write(ts_path, ts)
                .map_err(|err| Error::string(&format!("write {ts_path}: {err}")))?;
            println!("typescript client written to {ts_path}");
        }
        Ok(())
    }
}
