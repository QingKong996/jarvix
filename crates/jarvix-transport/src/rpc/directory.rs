use super::{VERSION, failure, parse, response, stdin_frames, types::*, write_frame};
use crate::Directory;
use serde_json::Value;
use std::{io, path::Path};

impl From<crate::directory::ProjectInfo> for Project {
    fn from(info: crate::directory::ProjectInfo) -> Self {
        let read_only_reason = info.read_only_reason();
        let p = info.project;
        Self {
            id: p.id.to_string(),
            name: p.name,
            primary_workspace_id: p.primary_workspace_id.to_string(),
            created_at: p.created_at,
            updated_at: p.updated_at,
            read_only_reason,
            workspaces: info
                .workspaces
                .into_iter()
                .map(|w| Workspace {
                    id: w.id.to_string(),
                    project_id: w.project_id.to_string(),
                    name: w.name,
                    path: w.path.display().to_string(),
                    is_primary: w.is_primary,
                    created_at: w.created_at,
                    updated_at: w.updated_at,
                })
                .collect(),
        }
    }
}

fn invalid() -> RpcError {
    RpcError::new(ErrorCode::InvalidParams, "Invalid params")
}
fn failed(e: impl std::fmt::Display) -> RpcError {
    RpcError::new(ErrorCode::OperationFailed, e.to_string())
}

macro_rules! routes {
    ($($name:ident $method:literal ($service:ident, $arg:ident: $params:ty) -> $result:ty $body:block)*) => {
        $(fn $name($service: &Directory, $arg: $params) -> Result<$result, RpcError> $body)*

        pub(super) fn dispatch(directory: &Directory, method: &str, params: Value) -> Result<Value, RpcError> {
            match method {
                $($method => {
                    let input = serde_json::from_value(params).map_err(|_| invalid())?;
                    serde_json::to_value($name(directory, input)?).map_err(failed)
                },)*
                _ => Err(RpcError::new(ErrorCode::MethodNotFound, "Method not found"))
            }
        }

        #[cfg(feature = "codegen")]
        pub(super) fn methods(cfg: &ts_rs::Config, schemas: &mut schemars::SchemaGenerator) -> Vec<Value> {
            use ts_rs::TS;
            vec![$(serde_json::json!({
                "method": $method,
                "name": stringify!($name),
                "params": <$params>::name(cfg),
                "result": <$result>::name(cfg),
                "paramsSchema": schemas.subschema_for::<$params>(),
                "resultSchema": schemas.subschema_for::<$result>(),
            })),*]
        }
    }
}

routes! {
    list_projects "project/list" (directory, _input: Empty) -> Vec<Project> {
        Ok(directory.registry().list().map_err(failed)?.into_iter().map(Into::into).collect())
    }
    get_project "project/get" (directory, input: ProjectId) -> Project {
        directory.registry().get(&input.project_id).map(Into::into).map_err(failed)
    }
    create_project "project/create" (directory, input: RegisterProject) -> Project {
        directory.registry().create(Path::new(&input.path), input.name.as_deref())
            .map(Into::into).map_err(failed)
    }
    rename_project_item "project/rename" (directory, input: Rename) -> Project {
        directory.registry().rename(&input.project_id, input.workspace_id.as_deref(), &input.name)
            .map(Into::into).map_err(failed)
    }
    delete_project "project/delete" (directory, input: ProjectId) -> () {
        directory.registry().delete(&input.project_id).map_err(failed)
    }
    add_workspace "workspace/add" (directory, input: WorkspacePath) -> Project {
        directory.registry().add(&input.project_id, Path::new(&input.path))
            .map(Into::into).map_err(failed)
    }
    remove_workspace "workspace/remove" (directory, input: WorkspaceId) -> Project {
        directory.registry().remove(&input.project_id, &input.workspace_id)
            .map(Into::into).map_err(failed)
    }
    repoint_primary "workspace/repoint" (directory, input: WorkspacePath) -> Project {
        directory.registry().repoint(&input.project_id, Path::new(&input.path))
            .map(Into::into).map_err(failed)
    }
    project_sessions "project/sessions" (directory, input: SessionPage) -> Vec<SessionInfo> {
        let rows = directory.sessions(&input.project_id, input.archived, input.limit, input.offset)
            .map_err(failed)?;
        Ok(rows.into_iter().map(|row| {
            let summary = row.summary;
            SessionInfo {
                project_id: summary.project_id.to_string(),
                session_id: summary.id,
                title: summary.title,
                title_generating: false,
                preview: summary.preview,
                created_at: Some(summary.created_at),
                updated_at: summary.updated_at.to_rfc3339(),
                archived_at: row.archived_at.map(|time| time.to_rfc3339()),
                parent_session_id: summary.parent_session_id,
            }
        }).collect())
    }
}

pub async fn serve_directory(directory: Directory) -> io::Result<()> {
    let mut input = stdin_frames()?;
    let mut initialized = false;
    let mut output = tokio::io::stdout();
    while let Some(line) = input.recv().await {
        let request = match parse(&line?) {
            Ok(request) => request,
            Err(error) => {
                write_frame(&mut output, failure(Value::Null, error)).await?;
                continue;
            }
        };
        let shutdown = initialized && request.method == "shutdown";
        let result = match request.method.as_str() {
            "initialize" if initialized => Err(RpcError::new(
                ErrorCode::AlreadyInitialized,
                "Already initialized",
            )),
            "initialize" => match serde_json::from_value::<Initialize>(request.params) {
                Ok(i) if i.protocol_version == VERSION => {
                    initialized = true;
                    serde_json::to_value(Initialized {
                        protocol_version: VERSION,
                        cwd: std::env::current_dir()?.display().to_string(),
                        project_id: None,
                        goal: None,
                        session_id: String::new(),
                        read_only_reason: None,
                    })
                    .map_err(failed)
                }
                Ok(_) => Err(RpcError::new(
                    ErrorCode::VersionMismatch,
                    "Protocol version mismatch",
                )),
                Err(_) => Err(invalid()),
            },
            _ if !initialized => Err(RpcError::new(ErrorCode::NotInitialized, "Initialize first")),
            "shutdown" => Ok(Value::Null),
            method => dispatch(&directory, method, request.params),
        };
        if let Some(frame) = response(request.id, result) {
            write_frame(&mut output, frame).await?;
        }
        if shutdown {
            break;
        }
    }
    Ok(())
}
