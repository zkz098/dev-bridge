pub mod fs_read;
pub mod fs_write;
pub mod outline;
pub mod patch;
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
    GlobFilesParams, ListDirParams, ReadFileOutput, ReadFileParams, SearchFilesParams,
    glob_files_impl, list_dir_impl, read_file_impl, search_files_impl,
};
use self::fs_write::{
    DeleteFileParams, EditFileParams, MoveFileParams, MutationOutput, WriteFileParams,
    delete_file_impl, edit_file_impl, move_file_impl, write_file_impl,
};
use self::outline::{FileOutlineParams, file_outline_impl};
use self::patch::{ApplyPatchParams, apply_patch_impl};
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

    #[tool(
        description = "Read a UTF-8 text file (optionally by line range) or a supported image file (PNG/JPEG/GIF/WebP) within the workspace."
    )]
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
        let outcome = match &res {
            Ok(_) => "ok".to_string(),
            Err(err) => format!("err: {err}"),
        };
        self.record_audit_raw(&actor, "read_file", &summary, outcome, started, None)
            .await;
        match res {
            Ok(ReadFileOutput::Text(text)) => {
                Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
            }
            Ok(ReadFileOutput::Image {
                mime_type,
                data_base64,
                description,
            }) => Ok(CallToolResult::success(vec![
                ContentBlock::text(description),
                ContentBlock::image(data_base64, mime_type),
            ])),
            Err(err) => Ok(CallToolResult::error(vec![ContentBlock::text(err)])),
        }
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
        self.record_audit(&actor, "list_dir", &summary, &res, started, None)
            .await;
        to_tool_result(res)
    }

    #[tool(
        description = "Find files matching a glob pattern (e.g. `**/*.rs`) within the workspace, respecting .gitignore."
    )]
    async fn glob_files(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(params): Parameters<GlobFilesParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let actor = extract_actor(&ctx);
        let summary = params.pattern.clone();
        let started = Instant::now();
        let sandbox = self.state.sandbox.read().await.clone();
        let res = glob_files_impl(&sandbox, &params).await;
        self.record_audit(&actor, "glob_files", &summary, &res, started, None)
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
        self.record_audit(&actor, "search_files", &summary, &res, started, None)
            .await;
        to_tool_result(res)
    }

    #[tool(
        description = "Extract a lightweight AST symbol outline (functions, structs, classes, methods, headings) with line ranges for a source file."
    )]
    async fn file_outline(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(params): Parameters<FileOutlineParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let actor = extract_actor(&ctx);
        let summary = params.path.clone();
        let started = Instant::now();
        let sandbox = self.state.sandbox.read().await.clone();
        let res = file_outline_impl(&sandbox, &params).await;
        self.record_audit(&actor, "file_outline", &summary, &res, started, None)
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
        let res = write_file_impl(
            &sandbox,
            self.state.approval.as_ref(),
            &self.state.rollback,
            &actor,
            &params,
        )
        .await;
        self.finish_mutation(&actor, "write_file", &summary, res, started)
            .await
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
        let res = edit_file_impl(
            &sandbox,
            self.state.approval.as_ref(),
            &self.state.rollback,
            &actor,
            &params,
        )
        .await;
        self.finish_mutation(&actor, "edit_file", &summary, res, started)
            .await
    }

    #[tool(
        description = "Apply a single-file or multi-file unified diff patch atomically inside the workspace."
    )]
    async fn apply_patch(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(params): Parameters<ApplyPatchParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let actor = extract_actor(&ctx);
        let summary = format!("patch ({} bytes)", params.patch.len());
        let started = Instant::now();
        let sandbox = self.state.sandbox.read().await.clone();
        let res = apply_patch_impl(
            &sandbox,
            self.state.approval.as_ref(),
            &self.state.rollback,
            &actor,
            &params,
        )
        .await;
        self.finish_mutation(&actor, "apply_patch", &summary, res, started)
            .await
    }

    #[tool(description = "Delete a file or directory inside the workspace.")]
    async fn delete_file(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(params): Parameters<DeleteFileParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let actor = extract_actor(&ctx);
        let summary = params.path.clone();
        let started = Instant::now();
        let sandbox = self.state.sandbox.read().await.clone();
        let res = delete_file_impl(
            &sandbox,
            self.state.approval.as_ref(),
            &self.state.rollback,
            &actor,
            &params,
        )
        .await;
        self.finish_mutation(&actor, "delete_file", &summary, res, started)
            .await
    }

    #[tool(description = "Move or rename a file or directory inside the workspace.")]
    async fn move_file(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(params): Parameters<MoveFileParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let actor = extract_actor(&ctx);
        let summary = format!("{} -> {}", params.from, params.to);
        let started = Instant::now();
        let sandbox = self.state.sandbox.read().await.clone();
        let res = move_file_impl(
            &sandbox,
            self.state.approval.as_ref(),
            &self.state.rollback,
            &actor,
            &params,
        )
        .await;
        self.finish_mutation(&actor, "move_file", &summary, res, started)
            .await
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
        self.record_audit(&actor, "run_command", &summary, &res, started, None)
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
        self.record_audit(&actor, "get_command_status", &summary, &res, started, None)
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
        self.record_audit(&actor, "kill_command", &summary, &res, started, None)
            .await;
        to_tool_result(res)
    }

    async fn finish_mutation(
        &self,
        actor: &str,
        tool: &str,
        summary: &str,
        res: Result<MutationOutput, String>,
        started: Instant,
    ) -> Result<CallToolResult, ErrorData> {
        match res {
            Ok(out) => {
                self.record_audit_raw(
                    actor,
                    tool,
                    summary,
                    "ok".to_string(),
                    started,
                    out.rollback_id,
                )
                .await;
                Ok(CallToolResult::success(vec![ContentBlock::text(
                    out.message,
                )]))
            }
            Err(err) => {
                self.record_audit_raw(actor, tool, summary, format!("err: {err}"), started, None)
                    .await;
                Ok(CallToolResult::error(vec![ContentBlock::text(err)]))
            }
        }
    }

    async fn record_audit(
        &self,
        actor: &str,
        tool: &str,
        summary: &str,
        res: &Result<String, String>,
        started: Instant,
        rollback_id: Option<String>,
    ) {
        let outcome = match res {
            Ok(_) => "ok".to_string(),
            Err(err) => format!("err: {err}"),
        };
        self.record_audit_raw(actor, tool, summary, outcome, started, rollback_id)
            .await;
    }

    async fn record_audit_raw(
        &self,
        actor: &str,
        tool: &str,
        summary: &str,
        outcome: String,
        started: Instant,
        rollback_id: Option<String>,
    ) {
        self.state
            .audit
            .record(AuditEntry {
                timestamp: Utc::now(),
                actor: actor.to_string(),
                tool: tool.to_string(),
                summary: summary.to_string(),
                outcome,
                duration_ms: started.elapsed().as_millis() as u64,
                rollback_id,
                rolled_back: false,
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
                "Remote development MCP server scoped to configured workspace roots. Use read_file, list_dir, glob_files, search_files, file_outline, write_file, edit_file, apply_patch, delete_file, move_file, run_command, get_command_status, and kill_command.",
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
