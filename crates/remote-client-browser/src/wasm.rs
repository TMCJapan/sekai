//! `wasm-bindgen` surface consumed by the site's JavaScript package.

use sekai_remote_client::{RemoteClient as _, RemoteError, RepositoryCommit, RepositoryRef};
use sekai_util::RepoAddress;
use serde::Serialize;
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::wasm_bindgen;

use crate::BrowserRemoteClient;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RepositoryRefDto {
    name: String,
    commit: String,
    created_at_ms: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RepositoryCommitDto {
    id: String,
    created_at_ms: u64,
}

#[derive(Serialize)]
struct ErrorDto {
    kind: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
}

fn to_js_error(error: &RemoteError) -> JsValue {
    let (kind, status, code) = match error {
        RemoteError::MissingRepository => ("missing_repository", None, None),
        RemoteError::InvalidBaseUri { .. } => ("invalid_base_uri", None, None),
        RemoteError::NotLoggedIn { .. } => ("not_logged_in", None, None),
        RemoteError::ExpiredCredential { .. } => ("expired_credential", None, None),
        RemoteError::Unreachable { .. } => ("unreachable", None, None),
        RemoteError::Http { status, code, .. } => ("http", Some(*status), code.clone()),
        RemoteError::Protocol { .. } => ("protocol", None, None),
        RemoteError::Local { .. } => ("local", None, None),
    };
    let message = error.to_string();
    let dto = ErrorDto {
        kind,
        message: message.clone(),
        status,
        code,
    };
    serde_wasm_bindgen::to_value(&dto).unwrap_or_else(|_| JsValue::from_str(&message))
}

fn encode_value<T: Serialize>(value: &T) -> Result<JsValue, JsValue> {
    serde_wasm_bindgen::to_value(value).map_err(|err| {
        to_js_error(&RemoteError::Local {
            message: format!("failed to encode response: {err}"),
        })
    })
}

#[wasm_bindgen(js_name = BrowserRemoteClient)]
pub struct WasmBrowserRemoteClient {
    inner: BrowserRemoteClient,
}

#[wasm_bindgen(js_class = BrowserRemoteClient)]
impl WasmBrowserRemoteClient {
    #[wasm_bindgen(constructor)]
    pub fn new(base_uri: &str, organization: &str, name: &str) -> Result<Self, JsValue> {
        let address = RepoAddress::parse(&format!("{organization}/{name}")).map_err(|err| {
            to_js_error(&RemoteError::Local {
                message: format!("invalid repository address: {err}"),
            })
        })?;
        let inner = BrowserRemoteClient::new(base_uri, address).map_err(|err| to_js_error(&err))?;
        Ok(Self { inner })
    }

    #[wasm_bindgen(js_name = listRefs)]
    pub async fn list_refs(&self) -> Result<JsValue, JsValue> {
        let refs = self
            .inner
            .list_repository_refs()
            .await
            .map_err(|err| to_js_error(&err))?;
        let dtos: Vec<RepositoryRefDto> = refs.iter().map(ref_dto).collect();
        encode_value(&dtos)
    }

    #[wasm_bindgen(js_name = listCommits)]
    pub async fn list_commits(
        &self,
        revision: &str,
        limit: Option<u32>,
    ) -> Result<JsValue, JsValue> {
        let limit = limit.map_or(0, |limit| usize::try_from(limit).unwrap_or(usize::MAX));
        let commits = self
            .inner
            .list_repository_commits(revision, limit)
            .await
            .map_err(|err| to_js_error(&err))?;
        let dtos: Vec<RepositoryCommitDto> = commits.iter().map(commit_dto).collect();
        encode_value(&dtos)
    }
}

fn ref_dto(reference: &RepositoryRef) -> RepositoryRefDto {
    RepositoryRefDto {
        name: reference.name.full_name(),
        commit: reference.commit.to_string(),
        created_at_ms: reference.created_at_ms,
    }
}

fn commit_dto(commit: &RepositoryCommit) -> RepositoryCommitDto {
    RepositoryCommitDto {
        id: commit.id.to_string(),
        created_at_ms: commit.created_at_ms,
    }
}
