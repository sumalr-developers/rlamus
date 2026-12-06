use std::{fmt::Display, sync::Arc};

use smol_str::ToSmolStr as _;

use crate::{
    push,
    request::CreateTask,
    state::{AppFoundation, AppState},
    task::{Task, TaskRegistry, TaskState},
};

pub async fn run_task<F>(input: CreateTask, app: Arc<AppFoundation>, set_state: F)
where
    F: AsyncFn(TaskState) -> (),
{
    set_state(TaskState::Scraping).await;

    let doc = match app.scraper.get_markdown_uncropped(input.url).await {
        Ok(doc) => doc,
        Err(err) => {
            set_state(TaskState::Failed(
                format!("Page scraping failed: {err}").into(),
            ))
            .await;
            return;
        }
    };

    let title = doc.title.map(|it| it.to_smolstr());
    set_state(TaskState::Summarizing {
        title: title.clone(),
    })
    .await;
    let summary = match app.summarizer.summarize(&doc.content).await {
        Ok(summary) => {
            let ss = summary.to_smolstr();
            set_state(TaskState::Embedding {
                title: title.clone(),
                summary: ss.clone(),
            })
            .await;
            ss
        }
        Err(err) => {
            set_state(TaskState::Failed(
                format!("Summarization failed: {err}").into(),
            ))
            .await;
            return;
        }
    };

    match app.embedder.get_embeddings([summary.clone()]).await {
        Ok(response) => {
            set_state(TaskState::Done {
                title: title.clone(),
                summary: summary.clone(),
                embedding: response.embeddings.into_iter().next().unwrap(),
                embedding_model: response.model_name,
            })
            .await;
        }
        Err(err) => {
            set_state(TaskState::Failed(format!("Embedding failed: {err}").into())).await;
            return;
        }
    }
}

pub async fn update_task_state<R>(
    task: Task,
    input: &CreateTask,
    state: &AppState<R>,
    foundation: &AppFoundation,
) where
    R: TaskRegistry + Sync + 'static,
    R::Error: Display + Send + 'static,
{
    state.expire.lock().await.insert(task.id).await;
    if let Some(client) = foundation.apn_client.as_ref()
        && let Some(device_token) = input.apn_device_token.as_ref()
        && let Some(topic) = input.apn_topic.as_ref()
    {
        tracing::trace!("push APN");
        _ = push::apn_state_change(&task, client, device_token, Some(topic))
                        .await
                        .inspect_err(|err| {
                            tracing::error!({ topic = ?topic, device_token = ?device_token }, "unable to push APN: {err}")
                        });
    } else {
        tracing::trace!("no APN configured, skipping");
    }

    _ = state
        .registry
        .insert(task)
        .await
        .inspect_err(|err| tracing::error!("failed to update task state: {err}"));
}
