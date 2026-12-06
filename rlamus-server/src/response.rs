use axum::{Json, http::StatusCode, response::{IntoResponse, Response}};
use rlamus_core::embeddings;
use serde::Serialize;
use uuid::Uuid;

use crate::task::Task;

pub struct CreateTaskSuccess {
    pub task_id: Uuid,
}

pub enum GetTask {
    NotFound,
    Found(Task),
}

pub enum DeleteTask {
    NotFound,
    Deleted,
}

pub enum PatchTaskResponse {
    NotFound,
    Patched,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct GetEmbeddingsSuccess {
    embeddings: Vec<Vec<f32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_name: Option<String>,
}

pub struct InternalServerError(anyhow::Error);

impl From<Option<Task>> for GetTask {
    fn from(value: Option<Task>) -> Self {
        value.map(Self::Found).unwrap_or(Self::NotFound)
    }
}

impl From<Option<Task>> for DeleteTask {
    fn from(value: Option<Task>) -> Self {
        match value {
            Some(_) => Self::Deleted,
            None => Self::NotFound,
        }
    }
}

impl IntoResponse for CreateTaskSuccess {
    fn into_response(self) -> Response {
        Response::builder()
            .status(StatusCode::CREATED)
            .body(self.task_id.to_string().into())
            .unwrap()
    }
}

impl IntoResponse for GetTask {
    fn into_response(self) -> Response {
        match self {
            GetTask::NotFound => Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body("Task not found".into())
                .unwrap(),
            GetTask::Found(task) => Json(task).into_response(),
        }
    }
}

impl IntoResponse for DeleteTask {
    fn into_response(self) -> Response {
        match self {
            DeleteTask::NotFound => Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body("Task not found".into())
                .unwrap(),
            DeleteTask::Deleted => Response::builder()
                .status(StatusCode::OK)
                .body("Task deleted".into())
                .unwrap(),
        }
    }
}

impl IntoResponse for PatchTaskResponse {
    fn into_response(self) -> Response {
        match self {
            PatchTaskResponse::NotFound => Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body("Task not found".into())
                .unwrap(),
            PatchTaskResponse::Patched => Response::builder()
                .status(StatusCode::ACCEPTED)
                .body("Task patched".into())
                .unwrap(),
        }
    }
}

impl IntoResponse for InternalServerError {
    fn into_response(self) -> Response {
        (StatusCode::INTERNAL_SERVER_ERROR, self.0.to_string()).into_response()
    }
}

impl From<Option<Task>> for PatchTaskResponse {
    fn from(value: Option<Task>) -> Self {
        match value {
            Some(_) => Self::Patched,
            None => Self::NotFound,
        }
    }
}

impl<E> From<E> for InternalServerError
where
    E: std::error::Error + Send + Sync + 'static,
{
    fn from(value: E) -> Self {
        Self(anyhow::Error::new(value))
    }
}

impl From<embeddings::Response> for GetEmbeddingsSuccess {
    fn from(value: embeddings::Response) -> Self {
        Self {
            embeddings: value.embeddings,
            model_name: Some(value.model_name),
        }
    }
}

