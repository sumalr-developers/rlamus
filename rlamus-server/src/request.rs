use std::str::FromStr;

use axum::{
    Form, Json, RequestExt as _,
    extract::{FromRequest, Request},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rlamus_core::scraper::PatchSize;
use serde::Deserialize;
use smol_str::SmolStr;

#[derive(Debug, Deserialize, Clone)]
pub struct CreateTask {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apn_device_token: Option<SmolStr>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apn_topic: Option<SmolStr>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct PatchTask {
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apn_device_token: Option<SmolStr>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apn_topic: Option<SmolStr>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct GetEmbeddings {
    pub queries: Vec<String>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct GetScreenshots {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<StringOrU32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<StringOrU32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum StringOrU32 {
    String(String),
    U32(u32),
}

pub struct JsonOrForm<T>(pub T);

impl<S, T> FromRequest<S> for JsonOrForm<T>
where
    S: Send + Sync,
    Json<T>: FromRequest<()>,
    Form<T>: FromRequest<()>,
    T: 'static,
{
    type Rejection = Response;

    async fn from_request(req: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let content_type_header = req.headers().get(axum::http::header::CONTENT_TYPE);
        let content_type = content_type_header.and_then(|value| value.to_str().ok());

        if let Some(content_type) = content_type {
            if content_type.starts_with("application/json") {
                let Json(payload) = req.extract().await.map_err(IntoResponse::into_response)?;
                return Ok(Self(payload));
            }

            if content_type.starts_with("application/x-www-form-urlencoded") {
                let Form(payload) = req.extract().await.map_err(IntoResponse::into_response)?;
                return Ok(Self(payload));
            }
        }

        Err(StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response())
    }
}

impl StringOrU32 {
    fn parse<F: FromStr>(&self) -> Result<F, F::Err> {
        match self {
            StringOrU32::String(s) => s.parse::<F>(),
            StringOrU32::U32(i) => StringOrU32::String(format!("{i}")).parse(),
        }
    }
}

impl GetScreenshots {
    pub fn get_patch_size(&self) -> Result<PatchSize, <u32 as FromStr>::Err> {
        if self.width.is_none() && self.height.is_none() {
            return Ok(PatchSize::default());
        }
        Ok(PatchSize {
            width: self.width.as_ref().map(|it| it.parse()).transpose()?,
            height: self.height.as_ref().map(|it| it.parse()).transpose()?,
        })
    }
}
