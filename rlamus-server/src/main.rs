use std::{borrow::Cow, convert::Infallible, fmt::Display, future, sync::Arc, time::Duration};

use anyhow::anyhow;
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State},
    response::{IntoResponse, Sse, sse},
    routing::{delete, get, patch, post},
};
use clap::{CommandFactory, Parser};
use futures::{Stream, StreamExt};
use imageproc::image::{self, EncodableLayout, ImageEncoder};
use rlamus_core::{
    embeddings::Embeddings,
    environ,
    ollama::OllamaRunner,
    scraper::{
        Scraper,
        chromiumoxide::{BrowserConfig, handler::viewport::Viewport},
        compatiblity::CompatibilityLayer,
        youtube::YouTubeSiteScraper,
    },
    summarize::Summarize,
};
use tokio::sync::Mutex;
use tokio_util::task::AbortOnDropHandle;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};
use uuid::Uuid;

use crate::{
    args::Args,
    request::JsonOrForm,
    shutdown::shutdown_handler,
    state::{AppFoundation, AppState},
    task::{
        CachedRegistry, FsRegistry, Task, TaskRegistry, TaskState,
        expire::{Expire, WithTaskId},
    },
};

mod args;
mod push;
mod request;
mod response;
mod screenshot;
mod shutdown;
mod state;
mod task;

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let args = Args::parse();

    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer())
        .with(
            tracing_subscriber::EnvFilter::builder()
                .with_default_directive(args.verbosity.tracing_level_filter().into())
                .from_env_lossy(),
        )
        .init();

    let llm_ollama = OllamaRunner::default();
    let (app, state) = init(
        CachedRegistry::new(FsRegistry::new(&args.data_dir)),
        BrowserConfig::builder()
            .chrome_executable({
                let Some(path) = args
                    .chromium_binary
                    .and_then(|path| path.to_str().map(|s| s.to_owned()))
                    .or_else(|| std::env::var("CHROMIUM_BIN").ok())
                else {
                    let mut args = Args::command();
                    args.error(clap::error::ErrorKind::MissingRequiredArgument,
                        "Missing --chromium-bin CLI argument and CHROMIUM_BIN environment variable. Speicify one")
                        .exit();
                };
                path
            })
            .viewport(Some(Viewport {
                width: 1280,
                height: 1280,
                device_scale_factor: None,
                emulating_mobile: false,
                is_landscape: true,
                has_touch: false,
            }))
            .build()
            .unwrap(),
        llm_ollama.clone(),
        llm_ollama.with_model_from_env_or("EMBEDDING_MODEL", "hf.co/jinaai/jina-embeddings-v5-text-small-clustering:Q4_K_M"),
        args.apn,
        YouTubeSiteScraper::new(args.data_dir.join("youtube"))
    )
    .await
    .expect("Init app error");
    let listener = tokio::net::TcpListener::bind(&args.bind)
        .await
        .expect("Failed to bind");
    tracing::debug!("listening on {}", args.bind);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_handler(state))
        .await
        .unwrap();
}

async fn init<R>(
    tasks: R,
    browser: BrowserConfig,
    llm: OllamaRunner,
    embedding: OllamaRunner,
    apn: args::Apn,
    yt_scraper: YouTubeSiteScraper,
) -> anyhow::Result<(Router, Arc<AppState<R>>)>
where
    R: TaskRegistry + Send + Sync + 'static,
    R::Error: IntoResponse + Send + Sync + std::error::Error + WithTaskId,
{
    use apns_h2::ClientConfig;
    let apn_config = ClientConfig::new(if apn.apn_sandbox {
        apns_h2::Endpoint::Sandbox
    } else {
        apns_h2::Endpoint::Production
    });
    let apn_client = match (apn.certificate, apn.token) {
        (None, None) => None,
        (Some(_), Some(_)) => unreachable!(),
        (None, Some(token)) => {
            use apns_h2::Client;
            use std::fs::File;
            Some(Client::token(
                File::open(token.apn_p8)?,
                token.apn_p8_key_id,
                token.apn_p8_team_id,
                apn_config,
            )?)
        }
        (Some(cert), None) => {
            use apns_h2::Client;
            use std::fs::File;
            let env_password = std::env::var_os("APN_P12_PASSWORD");
            let password = env_password
                .as_ref()
                .map(|s| environ::from_os_str(s).map_err(|err| anyhow!(err)))
                .unwrap_or_else(|| {
                    cert.apn_p12_password
                        .map(Cow::Owned)
                        .ok_or(anyhow!("Missing --apn-p12-password and APN_P12_PASSWORD environment variable. Specific one"))
                })?;
            Some(Client::certificate(
                &mut File::open(cert.apn_p12)?,
                &password,
                apn_config,
            )?)
        }
    };
    let registry = Arc::new(tasks);
    let mut expire = Expire::new(registry.clone(), Duration::from_secs(60 * 60 * 24));

    if let Err(err) = expire.start().await {
        tracing::error!("failed to start expirer: {err}");
    }

    let state = Arc::new(AppState {
        registry: Arc::clone(&registry),
        handles: Default::default(),
        // tasks expire in 1 day
        expire: Mutex::new(expire),
    });
    let foundation = Arc::new(AppFoundation {
        scraper: Scraper::launch_browser(browser, llm.clone())
            .await?
            .compatibility_layer(CompatibilityLayer::default().with_site_scraper(yt_scraper)),
        summarizer: Summarize::new(llm),
        embedder: Embeddings::new(embedding),
        apn_client: apn_client,
    });
    Ok((
        Router::new()
            .route("/", get(root_handler))
            .route("/task", post(task_create_handler))
            .route("/task/{id}", get(task_get_handler))
            .route("/task/{id}", delete(task_delete_handler))
            .route("/task/{id}", patch(task_retry_handler))
            .route("/task/{id}/sse", get(task_sse_get_handler))
            .route("/embeddings", post(get_embeddings_handler))
            .route("/screenshots", post(get_screenshots_handler))
            .with_state((Arc::clone(&state), Arc::clone(&foundation))),
        state,
    ))
}

// ---- Handlers ----

async fn root_handler() -> &'static str {
    "rlamus-server api:1"
}

async fn task_create_handler<R>(
    State((app, foundation)): State<(Arc<AppState<R>>, Arc<AppFoundation>)>,
    JsonOrForm(input): JsonOrForm<request::CreateTask>,
) -> Result<response::CreateTaskSuccess, R::Error>
where
    R: TaskRegistry + Send + Sync + 'static,
    R::Error: IntoResponse + Display + Send,
{
    let task = Task::new(input.url.clone());
    let task_id = task.id.clone();
    app.registry.insert(task).await?;

    let handle = {
        let app = Arc::clone(&app);
        tokio::spawn(task::state::run_task(
            input.clone(),
            Arc::clone(&foundation),
            async move |state| {
                task::state::update_task_state(
                    Task {
                        id: task_id.clone(),
                        url: input.url.clone().into(),
                        state,
                    },
                    &input,
                    app.as_ref(),
                    foundation.as_ref(),
                )
                .await
            },
        ))
    };
    app.handles
        .write()
        .await
        .insert(task_id.clone(), AbortOnDropHandle::new(handle));

    Ok(response::CreateTaskSuccess { task_id })
}

async fn task_retry_handler<R>(
    State((app, foundation)): State<(Arc<AppState<R>>, Arc<AppFoundation>)>,
    Path(id): Path<Uuid>,
    JsonOrForm(input): JsonOrForm<request::PatchTask>,
) -> Result<response::PatchTaskResponse, R::Error>
where
    R: TaskRegistry + Send + Sync + 'static,
    R::Error: IntoResponse + Display + Send,
{
    let mut task = app.registry.get(&id).await?;
    if let Some(task) = task.as_mut() {
        if let Some(url) = input.url {
            task.url = url.clone().into();
        }
        task.state = TaskState::Init;
        app.registry.insert(task.clone()).await?;

        let task_url = task.url.clone();
        let create_input = request::CreateTask {
            url: task_url.clone().into(),
            apn_device_token: input.apn_device_token,
            apn_topic: input.apn_topic,
        };
        let handle = {
            let app = Arc::clone(&app);
            tokio::spawn(task::state::run_task(
                create_input.clone(),
                Arc::clone(&foundation),
                async move |state| {
                    task::state::update_task_state(
                        Task {
                            id: id.clone(),
                            url: task_url.clone(),
                            state,
                        },
                        &create_input,
                        app.as_ref(),
                        foundation.as_ref(),
                    )
                    .await
                },
            ))
        };
        app.handles
            .write()
            .await
            .insert(task.id, AbortOnDropHandle::new(handle));
    }
    Ok(task.into())
}

async fn task_get_handler<R>(
    State((app, _)): State<(Arc<AppState<R>>, Arc<AppFoundation>)>,
    Path(id): Path<Uuid>,
) -> Result<response::GetTask, R::Error>
where
    R: TaskRegistry + Sync + 'static,
    R::Error: IntoResponse + Send,
{
    let task = app.registry.get(&id).await?;
    if let Some(task) = task.as_ref() {
        app.expire.lock().await.insert(task.id).await;
    }
    Ok(task.into())
}

async fn task_delete_handler<R>(
    State((app, _)): State<(Arc<AppState<R>>, Arc<AppFoundation>)>,
    Path(id): Path<Uuid>,
) -> Result<response::DeleteTask, R::Error>
where
    R: TaskRegistry + Sync + 'static,
    R::Error: IntoResponse + Sync + Send,
{
    let task = app.registry.remove(&id).await?;
    if let Some(task) = task.as_ref() {
        app.expire.lock().await.remove(&task.id).await;
    }
    Ok(task.into())
}

async fn task_sse_get_handler<R>(
    State((app, _)): State<(Arc<AppState<R>>, Arc<AppFoundation>)>,
    Path(id): Path<Uuid>,
) -> Sse<impl Stream<Item = Result<sse::Event, Infallible>>>
where
    R: TaskRegistry + Send + Sync + 'static,
    R::Error: IntoResponse + Send + 'static,
{
    let current = app.registry.get(&id).await;
    if let Ok(Some(task)) = current.as_ref() {
        app.expire.lock().await.insert(task.id).await;
    }
    let stream = futures::stream::once(future::ready(current))
        .filter_map(async |it| it.ok())
        .chain(app.registry.changes_on(id))
        .then(async |change| {
            if let Some(task) = change {
                sse::Event::default()
                    .event("update")
                    .json_data(task)
                    .unwrap()
            } else {
                sse::Event::default().event("update").data("null")
            }
        })
        .map(Ok);

    Sse::new(stream).keep_alive(
        axum::response::sse::KeepAlive::new()
            .interval(Duration::from_secs(1))
            .text("keep-alive-text"),
    )
}

async fn get_embeddings_handler<S>(
    State((_, foundation)): State<(S, Arc<AppFoundation>)>,
    JsonOrForm(input): JsonOrForm<request::GetEmbeddings>,
) -> Result<Json<response::GetEmbeddingsSuccess>, response::InternalServerError> {
    let response = foundation.embedder.get_embeddings(input.queries).await?;
    Ok(Json(response.into()))
}

async fn get_screenshots_handler<S>(
    State((_, foundation)): State<(S, Arc<AppFoundation>)>,
    JsonOrForm(input): JsonOrForm<request::GetScreenshots>,
) -> Result<Bytes, response::InternalServerError> {
    let screenshots = foundation
        .scraper
        .get_screenshots(&input.url, input.get_patch_size()?)
        .await?;
    let mut buffer = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut buffer);
        for (idx, screenshot) in screenshots.into_iter().enumerate() {
            let mut image_data = Vec::new();
            let encoder = image::codecs::png::PngEncoder::new(&mut image_data);
            encoder.write_image(
                screenshot.image.as_bytes(),
                screenshot.image.width(),
                screenshot.image.height(),
                image::ExtendedColorType::Rgb8,
            )?;
            let mut image_header = tar::Header::new_gnu();
            image_header.set_size(image_data.len() as u64);
            image_header.set_cksum();
            image_header.set_mode(777);
            builder.append_data(
                &mut image_header,
                format!("s_{idx}.png"),
                image_data.as_bytes(),
            )?;

            let metadata_data =
                serde_json::to_vec::<screenshot::ScreenshotRect>(&screenshot.section.into())?;
            let mut metadata_header = tar::Header::new_gnu();
            metadata_header.set_size(metadata_data.len() as u64);
            metadata_header.set_cksum();
            metadata_header.set_mode(777);

            builder.append_data(
                &mut metadata_header,
                format!("s_{idx}.json"),
                metadata_data.as_bytes(),
            )?;
        }
        builder.finish()?;
    }
    Ok(buffer.into())
}
