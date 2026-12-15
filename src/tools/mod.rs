pub mod fs_read;
pub mod fs_write;
pub mod shell;

use std::time::Instant;

use chrono::Utc;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ErrorData, ServerHandler, tool, tool_handler, tool_router};

use crate::audit::AuditEntry;
use crate::auth::AuthenticatedUser;
use crate::state::AppState;

use self::fs_read::{
    ListDirParams, ReadFileParams, SearchFilesParams, list_dir_impl, read_file_impl,
    search_files_impl,
};
use self::fs_write::{EditFileParams, WriteFileParams, edit_file_impl, write_file_impl};
use self::shell::{
    GetCommandStatusParams, KillCommandParams, RunCommandParams, get_command_status_impl,
    kill_command_impl, run_command_impl,
};

/// MCP server handler exposing sandboxed file and shell tools for remote development.
#[derive(Clone)]
pub struct DevBridgeServer {
    state: AppState,
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl DevBridgeServer {
    /// Construct a new [`DevBridgeServer`] backed by shared [`AppState`].
    pub fn new(state: AppState) -> Self {
        Self {
            state,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(description = "Read a UTF-8 text file within the workspace, optionally by line range.")]
    async fn read_file(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(params): Parameters<ReadFileParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let actor = extract_actor(&ctx);
        let summary = params.path.clone();
        let started = Instant::now();
        let sandbox = self.state.sandbox.read().await.clone();
        let res = read_file_impl(&sandbox, &params).await;
        self.record_audit(&actor, "read_file", &summary, &res, started)
            .await;
        to_tool_result(res)
    }

    #[tool(description = "List directory contents within the workspace, respecting .gitignore.")]
    async fn list_dir(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(params): Parameters<ListDirParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let actor = extract_actor(&ctx);
        let summary = params.path.clone().unwrap_or_else(|| ".".to_string());
        let started = Instant::now();
        let sandbox = self.state.sandbox.read().await.clone();
        let res = list_dir_impl(&sandbox, &params).await;
        self.record_audit(&actor, "list_dir", &summary, &res, started)
            .await;
        to_tool_result(res)
    }

    #[tool(description = "Search text files in the workspace using a regular expression.")]
    async fn search_files(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(params): Parameters<SearchFilesParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let actor = extract_actor(&ctx);
        let summary = params.pattern.clone();
        let started = Instant::now();
        let sandbox = self.state.sandbox.read().await.clone();
        let res = search_files_impl(&sandbox, &params).await;
        self.record_audit(&actor, "search_files", &summary, &res, started)
            .await;
        to_tool_result(res)
    }

    #[tool(description = "Create, overwrite, or append to a file inside the workspace.")]
    async fn write_file(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(params): Parameters<WriteFileParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let actor = extract_actor(&ctx);
        let summary = params.path.clone();
        let started = Instant::now();
        let sandbox = self.state.sandbox.read().await.clone();
        let res = write_file_impl(&sandbox, self.state.approval.as_ref(), &actor, &params).await;
        self.record_audit(&actor, "write_file", &summary, &res, started)
            .await;
        to_tool_result(res)
    }

    #[tool(description = "Edit an existing file inside the workspace via exact text replacement.")]
    async fn edit_file(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(params): Parameters<EditFileParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let actor = extract_actor(&ctx);
        let summary = params.path.clone();
        let started = Instant::now();
        let sandbox = self.state.sandbox.read().await.clone();
        let res = edit_file_impl(&sandbox, self.state.approval.as_ref(), &actor, &params).await;
        self.record_audit(&actor, "edit_file", &summary, &res, started)
            .await;
        to_tool_result(res)
    }

    #[tool(
        description = "Run a shell command in the workspace. Waits briefly and returns task_id if still running."
    )]
    async fn run_command(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(params): Parameters<RunCommandParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let actor = extract_actor(&ctx);
        let summary = params.command.clone();
        let started = Instant::now();
        let sandbox = self.state.sandbox.read().await.clone();
        let res = run_command_impl(
            &sandbox,
            self.state.approval.as_ref(),
            &self.state.tasks,
            &actor,
            &params,
        )
        .await
        .and_then(|snap| serde_json::to_string_pretty(&snap).map_err(|e| e.to_string()));
        self.record_audit(&actor, "run_command", &summary, &res, started)
            .await;
        to_tool_result(res)
    }

    #[tool(description = "Check status and captured output of a background shell command.")]
    async fn get_command_status(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(params): Parameters<GetCommandStatusParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let actor = extract_actor(&ctx);
        let summary = params.task_id.clone();
        let started = Instant::now();
        let res = get_command_status_impl(&self.state.tasks, &params)
            .await
            .and_then(|snap| serde_json::to_string_pretty(&snap).map_err(|e| e.to_string()));
        self.record_audit(&actor, "get_command_status", &summary, &res, started)
            .await;
        to_tool_result(res)
    }

    #[tool(description = "Terminate a running background shell command by task_id.")]
    async fn kill_command(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(params): Parameters<KillCommandParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let actor = extract_actor(&ctx);
        let summary = params.task_id.clone();
        let started = Instant::now();
        let res = kill_command_impl(
            self.state.approval.as_ref(),
            &self.state.tasks,
            &actor,
            &params,
        )
        .await
        .and_then(|snap| serde_json::to_string_pretty(&snap).map_err(|e| e.to_string()));
        self.record_audit(&actor, "kill_command", &summary, &res, started)
            .await;
        to_tool_result(res)
    }

    async fn record_audit(
        &self,
        actor: &str,
        tool: &str,
        summary: &str,
        res: &Result<String, String>,
        started: Instant,
    ) {
        let outcome = match res {
            Ok(_) => "ok".to_string(),
            Err(err) => format!("err: {err}"),
        };
        self.state
            .audit
            .record(AuditEntry {
                timestamp: Utc::now(),
                actor: actor.to_string(),
                tool: tool.to_string(),
                summary: summary.to_string(),
                outcome,
                duration_ms: started.elapsed().as_millis() as u64,
            })
            .await;
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for DevBridgeServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("dev-bridge", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Remote development MCP server scoped to configured workspace roots. Use read_file, list_dir, search_files, write_file, edit_file, run_command, get_command_status, and kill_command.",
            )
    }
}

fn extract_actor(ctx: &RequestContext<RoleServer>) -> String {
    ctx.extensions
        .get::<axum::http::request::Parts>()
        .and_then(|parts| parts.extensions.get::<AuthenticatedUser>())
        .map(|u| u.email.clone())
        .unwrap_or_else(|| "unknown".to_string())
}

fn to_tool_result(res: Result<String, String>) -> Result<CallToolResult, ErrorData> {
    match res {
        Ok(text) => Ok(CallToolResult::success(vec![ContentBlock::text(text)])),
        Err(err) => Ok(CallToolResult::error(vec![ContentBlock::text(err)])),
    }
}
