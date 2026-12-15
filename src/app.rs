use async_trait::async_trait;
use loco_rs::{
    app::{AppContext, Hooks, Initializer},
    bgworker::Queue,
    boot::{create_app, BootResult, StartMode},
    config::Config,
    controller::AppRoutes,
    db::{self, truncate_table},
    environment::Environment,
    task::Tasks,
    Error, Result,
};
use migration::Migrator;
use std::path::Path;

#[cfg(feature = "full")]
use crate::workers::downloader::DownloadWorker;
#[allow(unused_imports)]
use crate::{
    controllers, doctype::DocTypeRegistry, initializers, models::_entities::users, shared, tasks,
    turso_db::TursoDb,
};
#[cfg(feature = "full")]
use loco_rs::bgworker::BackgroundWorker;

pub struct App;
#[async_trait]
impl Hooks for App {
    fn app_name() -> &'static str {
        env!("CARGO_CRATE_NAME")
    }

    fn app_version() -> String {
        format!(
            "{} ({})",
            env!("CARGO_PKG_VERSION"),
            option_env!("BUILD_SHA")
                .or(option_env!("GITHUB_SHA"))
                .unwrap_or("dev")
        )
    }

    async fn boot(
        mode: StartMode,
        environment: &Environment,
        config: Config,
    ) -> Result<BootResult> {
        create_app::<Self, Migrator>(mode, environment, config).await
    }

    async fn after_context(ctx: AppContext) -> Result<AppContext> {
        crate::controllers::health::mark_start();
        let db = TursoDb::connect(None)
            .await
            .map_err(|e| Error::Message(format!("Turso startup failed: {e}")))?;
        tracing::info!(path = db.path(), mvcc = true, "Turso database ready");
        ctx.shared_store.insert(db);
        #[cfg(feature = "full")]
        ctx.shared_store
            .insert(crate::devtools::ProcessManager::new());
        Ok(ctx)
    }

    async fn initializers(_ctx: &AppContext) -> Result<Vec<Box<dyn Initializer>>> {
        Ok(vec![Box::new(initializers::doctype::DocTypeInitializer)])
    }

    fn routes(_ctx: &AppContext) -> AppRoutes {
        let routes = AppRoutes::with_default_routes()
            .add_route(controllers::auth::routes())
            .add_route(controllers::health::routes())
            .add_route(crate::realtime::routes())
            .add_route(controllers::doctype::routes())
            .add_route(controllers::resource::routes())
            .add_route(controllers::method::routes())
            .add_route(controllers::api_v2::routes())
            .add_route(controllers::openapi::routes())
            .add_route(controllers::app_bundle::routes())
            .add_route(controllers::mcp::routes())
            .add_route(controllers::files::upload_routes())
            .add_route(controllers::files::routes())
            // The Desk bundle lives at /admin and calls the API under its base.
            .add_route(controllers::auth::admin_routes())
            .add_route(controllers::doctype::admin_routes())
            .add_route(controllers::resource::admin_routes())
            .add_route(controllers::method::admin_routes())
            .add_route(controllers::api_v2::admin_routes())
            .add_route(controllers::openapi::admin_routes())
            .add_route(controllers::app_bundle::admin_routes())
            .add_route(controllers::mcp::admin_routes())
            .add_route(controllers::files::admin_upload_routes())
            .add_route(crate::realtime::admin_routes())
            .add_route(crate::admin::routes())
            .add_route(crate::desk::routes())
            .add_route(crate::frontend::routes());
        // Full variant adds terminal-free dev services (process supervisor).
        #[cfg(feature = "full")]
        let routes = routes
            .add_route(crate::devtools::routes())
            .add_route(crate::devtools::admin_routes());
        routes
    }

    fn middlewares(
        ctx: &AppContext,
    ) -> Vec<Box<dyn loco_rs::controller::middleware::MiddlewareLayer>> {
        let mut stack = loco_rs::controller::middleware::default_middleware_stack(ctx);
        stack.push(Box::new(crate::metrics::RequestMetrics));
        stack.push(Box::new(crate::rate_limit::RateLimit(ctx.clone())));
        stack.push(Box::new(crate::frappe_errors::FrappeErrors(ctx.clone())));
        stack
    }

    async fn after_routes(router: axum::Router, ctx: &AppContext) -> Result<axum::Router> {
        Ok(controllers::api_v2::trailing_routes(router, ctx.clone()))
    }

    async fn connect_workers(_ctx: &AppContext, _queue: &Queue) -> Result<()> {
        #[cfg(feature = "full")]
        _queue.register(DownloadWorker::build(_ctx)).await?;
        Ok(())
    }

    #[allow(unused_variables)]
    fn register_tasks(tasks: &mut Tasks) {
        // tasks-inject (do not remove)
        tasks.register(tasks::user_create::UserCreate);
        tasks.register(tasks::db_maintenance::DbBackup);
        tasks.register(tasks::db_maintenance::DbCheckpoint);
        tasks.register(tasks::db_maintenance::DbVacuum);
        tasks.register(tasks::db_maintenance::DbConsole);
        tasks.register(tasks::db_maintenance::DbRestore);
        tasks.register(tasks::ops::ConfigSet);
        tasks.register(tasks::ops::ConfigGet);
        tasks.register(tasks::ops::Logs);
        tasks.register(tasks::openapi::OpenApiExport);
        tasks.register(tasks::app_bundle::AppExport);
        tasks.register(tasks::app_bundle::AppImport);
        tasks.register(tasks::app_bundle::AppWatch);
    }

    async fn truncate(ctx: &AppContext) -> Result<()> {
        truncate_table(&ctx.db, users::Entity).await?;
        Ok(())
    }

    async fn seed(ctx: &AppContext, base: &Path) -> Result<()> {
        db::seed::<users::ActiveModel>(&ctx.db, &base.join("users.yaml").display().to_string())
            .await?;
        Ok(())
    }
}
