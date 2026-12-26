//! Browser Fetch transport for `BrowserRemoteClient`.

use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};

use js_sys::Uint8Array;
use sekai_remote_client::protocol::{MAX_LIST_HASHES, MAX_RESPONSE_LEN};
use sekai_remote_client::{
    RemoteError, RemoteObject, RemotePushCommand, RemoteRef, RepoRecord, RepoSummary,
    RepositoryCommit, RepositoryRef,
};
use sekai_remote_client_wire::rest::{
    parse_advertisement_json, parse_error_body, parse_repo_record_json, parse_repo_summaries_json,
    parse_repository_commits_json, parse_repository_refs_json,
};
use sekai_remote_client_wire::{ObjectStreamDecoder, encode_push_body};
use sekai_util::{CommitId, RepoAddress, RepoName};
use serde::Serialize;
use url::Url;
use wasm_bindgen::JsCast as _;
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Headers, Request, RequestCredentials, RequestInit, RequestRedirect, Response};

use super::BrowserRemoteClient;

/// The browser transport's futures hold JS values, which are `!Send` because
/// they wrap single-threaded JS handles. `RemoteClient` keeps its `Send`
/// bounds for native tokio callers, so this wrapper lets the wasm-only
/// transport satisfy the shared trait.
struct SendFuture<F>(F);

// SAFETY: `wasm32-unknown-unknown` without threads has one execution thread;
// the wrapped future is polled on that thread and never sent elsewhere.
#[expect(
    clippy::non_send_fields_in_send_ty,
    reason = "the wrapped JS future stays on the single wasm thread"
)]
unsafe impl<F> Send for SendFuture<F> {}

impl<F: Future> Future for SendFuture<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // SAFETY: `SendFuture` has no Drop impl and never moves `F` out; the
        // inner future is pinned in place for its whole lifetime.
        let inner = unsafe { self.map_unchecked_mut(|future| &mut future.0) };
        inner.poll(cx)
    }
}

fn send_future<F: Future>(future: F) -> impl Future<Output = F::Output> + Send {
    SendFuture(future)
}

const MAX_ERROR_BODY_LEN: usize = 4 * 1024;

struct HttpResponse {
    status: u16,
    body: Vec<u8>,
}

impl HttpResponse {
    fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

fn js_error_message(value: &JsValue) -> String {
    if let Some(message) = value.as_string() {
        return message;
    }
    if let Ok(message) = js_sys::Reflect::get(value, &JsValue::from_str("message"))
        && let Some(message) = message.as_string()
    {
        return message;
    }
    format!("{value:?}")
}

fn local_error(message: impl Into<String>) -> RemoteError {
    RemoteError::Local {
        message: message.into(),
    }
}

fn http_error(operation: &str, status: u16, body: &str) -> RemoteError {
    match parse_error_body(body) {
        Some((code, message)) => RemoteError::Http {
            operation: operation.to_owned(),
            status,
            code: Some(code),
            message,
        },
        None => RemoteError::Http {
            operation: operation.to_owned(),
            status,
            code: None,
            message: body.to_owned(),
        },
    }
}

fn ensure_success(operation: &str, response: HttpResponse) -> Result<Vec<u8>, RemoteError> {
    if response.is_success() {
        return Ok(response.body);
    }
    let truncated = response.body.len() > MAX_ERROR_BODY_LEN;
    let prefix = &response.body[..response.body.len().min(MAX_ERROR_BODY_LEN)];
    let mut text = String::from_utf8_lossy(prefix).into_owned();
    if truncated {
        text.push_str("… (truncated)");
    }
    Err(http_error(operation, response.status, &text))
}

async fn request(
    operation: &str,
    method: &str,
    url: &Url,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<HttpResponse, RemoteError> {
    let window = web_sys::window().ok_or_else(|| local_error("browser window is unavailable"))?;
    let request_headers = Headers::new().map_err(|err| local_error(js_error_message(&err)))?;
    for (name, value) in headers {
        request_headers
            .set(name, value)
            .map_err(|err| local_error(js_error_message(&err)))?;
    }
    let init = RequestInit::new();
    init.set_method(method);
    init.set_credentials(RequestCredentials::Include);
    init.set_redirect(RequestRedirect::Error);
    init.set_headers_headers(&request_headers);
    if let Some(body) = body {
        init.set_body_opt_u8_array(Some(&Uint8Array::from(body)));
    }
    let request = Request::new_with_str_and_init(url.as_str(), &init)
        .map_err(|err| local_error(js_error_message(&err)))?;
    let promise = window.fetch_with_request(&request);
    let target = url.to_string();
    let response_value = JsFuture::from(promise)
        .await
        .map_err(|err| RemoteError::Unreachable {
            operation: operation.to_owned(),
            target: target.clone(),
            detail: js_error_message(&err),
        })?;
    let response: Response = response_value
        .dyn_into()
        .map_err(|_| RemoteError::Protocol {
            operation: operation.to_owned(),
            message: String::from("got an unexpected fetch response"),
        })?;
    let status = response.status();
    let body_promise = response
        .array_buffer()
        .map_err(|err| RemoteError::Protocol {
            operation: operation.to_owned(),
            message: format!("got an unreadable response: {}", js_error_message(&err)),
        })?;
    let buffer = JsFuture::from(body_promise)
        .await
        .map_err(|err| RemoteError::Protocol {
            operation: operation.to_owned(),
            message: format!("got an unreadable response: {}", js_error_message(&err)),
        })?;
    let body = Uint8Array::new(&buffer).to_vec();
    Ok(HttpResponse { status, body })
}

#[derive(Serialize)]
struct FetchRequest {
    want: Vec<String>,
    have: Vec<String>,
}

#[derive(Serialize)]
struct PushCommandsRequest {
    commands: Vec<PushCommandRequest>,
}

#[derive(Serialize)]
struct PushCommandRequest {
    #[serde(rename = "ref")]
    name: String,
    old: Option<String>,
    new: Option<String>,
    force: bool,
}

#[derive(Serialize)]
struct CreateRepoRequest<'a> {
    organization: &'a str,
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
}

pub(crate) fn list_refs(
    client: &BrowserRemoteClient,
) -> impl Future<Output = Result<Vec<RemoteRef>, RemoteError>> + Send {
    send_future(async move {
        let (repository_path, _) = client.repository_display()?;
        let url = super::endpoint(&client.base, &format!("{repository_path}/info/refs"))?;
        let operation = String::from("fetch");
        let response = request(
            &operation,
            "GET",
            &url,
            &[("accept", "application/json")],
            None,
        )
        .await?;
        let body = ensure_success(&operation, response)?;
        parse_advertisement_json(&body)
            .map_err(|message| RemoteError::Protocol { operation, message })
    })
}

pub(crate) fn get_commits(
    client: &BrowserRemoteClient,
    want: &[CommitId],
    have: &[CommitId],
) -> impl Future<Output = Result<Vec<RemoteObject>, RemoteError>> + Send {
    send_future(async move {
        let (repository_path, _) = client.repository_display()?;
        let url = super::endpoint(&client.base, &format!("{repository_path}/fetch"))?;
        let operation = String::from("fetch");
        let have: Vec<String> = have
            .iter()
            .take(MAX_LIST_HASHES)
            .map(ToString::to_string)
            .collect();
        let mut objects = Vec::new();
        let mut received_bytes = 0usize;
        for batch in want.chunks(MAX_LIST_HASHES) {
            let body = FetchRequest {
                want: batch.iter().map(ToString::to_string).collect(),
                have: have.clone(),
            };
            let body = serde_json::to_vec(&body).map_err(|err| RemoteError::Local {
                message: format!("failed to encode fetch request: {err}"),
            })?;
            let response = request(
                &operation,
                "POST",
                &url,
                &[
                    ("accept", "application/octet-stream"),
                    ("content-type", "application/json"),
                ],
                Some(&body),
            )
            .await?;
            let remaining = MAX_RESPONSE_LEN
                .checked_sub(received_bytes)
                .ok_or_else(|| RemoteError::Protocol {
                    operation: operation.clone(),
                    message: format!("response body exceeds the {MAX_RESPONSE_LEN} byte cap"),
                })?;
            let body = ensure_success(&operation, response)?;
            if body.len() > remaining {
                return Err(RemoteError::Protocol {
                    operation,
                    message: format!("response body exceeds the {MAX_RESPONSE_LEN} byte cap"),
                });
            }
            received_bytes =
                received_bytes
                    .checked_add(body.len())
                    .ok_or_else(|| RemoteError::Protocol {
                        operation: operation.clone(),
                        message: format!("response body exceeds the {MAX_RESPONSE_LEN} byte cap"),
                    })?;
            let mut decoder = ObjectStreamDecoder::new();
            decoder
                .push(&body)
                .map_err(|message| RemoteError::Protocol {
                    operation: operation.clone(),
                    message,
                })?;
            let batch_objects = decoder.finish().map_err(|message| RemoteError::Protocol {
                operation: operation.clone(),
                message,
            })?;
            objects.extend(batch_objects);
        }
        Ok(objects)
    })
}

pub(crate) fn push(
    client: &BrowserRemoteClient,
    commands: &[RemotePushCommand],
    objects: Vec<RemoteObject>,
) -> impl Future<Output = Result<(), RemoteError>> + Send {
    send_future(async move {
        let (repository_path, _) = client.repository_display()?;
        let url = super::endpoint(&client.base, &format!("{repository_path}/push"))?;
        let operation = String::from("push");
        let body = PushCommandsRequest {
            commands: commands
                .iter()
                .map(|command| PushCommandRequest {
                    name: command.name.full_name(),
                    old: command.old.map(|commit| commit.to_string()),
                    new: command.new.map(|commit| commit.to_string()),
                    force: command.force,
                })
                .collect(),
        };
        let commands_json = serde_json::to_string(&body).map_err(|err| RemoteError::Local {
            message: format!("failed to encode push commands: {err}"),
        })?;
        let body =
            encode_push_body(&commands_json, objects).map_err(|message| RemoteError::Protocol {
                operation: operation.clone(),
                message,
            })?;
        let response = request(
            &operation,
            "POST",
            &url,
            &[
                ("accept", "application/json"),
                ("content-type", "application/octet-stream"),
            ],
            Some(&body),
        )
        .await?;
        let _body = ensure_success(&operation, response)?;
        Ok(())
    })
}

pub(crate) fn create_repo(
    client: &BrowserRemoteClient,
    address: &RepoAddress,
    description: Option<&str>,
) -> impl Future<Output = Result<RepoRecord, RemoteError>> + Send {
    send_future(async move {
        let url = super::endpoint(&client.base, "v1/repos")?;
        let operation = String::from("create repo");
        let body = CreateRepoRequest {
            organization: address.organization().as_str(),
            name: address.name().as_str(),
            description,
        };
        let body = serde_json::to_vec(&body).map_err(|err| RemoteError::Local {
            message: format!("failed to encode repository request: {err}"),
        })?;
        let response = request(
            &operation,
            "POST",
            &url,
            &[
                ("accept", "application/json"),
                ("content-type", "application/json"),
            ],
            Some(&body),
        )
        .await?;
        let body = ensure_success(&operation, response)?;
        parse_repo_record_json(&body)
            .map_err(|message| RemoteError::Protocol { operation, message })
    })
}

pub(crate) fn list_repos(
    client: &BrowserRemoteClient,
    organization: Option<&RepoName>,
    limit: usize,
) -> impl Future<Output = Result<Vec<RepoSummary>, RemoteError>> + Send {
    send_future(async move {
        let operation = String::from("list repos");
        let mut url = super::endpoint(&client.base, "v1/repos")?;
        if let Some(organization) = organization {
            url.query_pairs_mut()
                .append_pair("organization", organization.as_str());
        }
        let response = request(
            &operation,
            "GET",
            &url,
            &[("accept", "application/json")],
            None,
        )
        .await?;
        let body = ensure_success(&operation, response)?;
        let mut summaries = parse_repo_summaries_json(&body)
            .map_err(|message| RemoteError::Protocol { operation, message })?;
        if limit > 0 {
            summaries.truncate(limit);
        }
        Ok(summaries)
    })
}

pub(crate) fn list_repository_refs(
    client: &BrowserRemoteClient,
) -> impl Future<Output = Result<Vec<RepositoryRef>, RemoteError>> + Send {
    send_future(async move {
        let (repository_path, _) = client.repository_display()?;
        let url = super::endpoint(&client.base, &format!("{repository_path}/refs"))?;
        let operation = String::from("list repository refs");
        let response = request(
            &operation,
            "GET",
            &url,
            &[("accept", "application/json")],
            None,
        )
        .await?;
        let body = ensure_success(&operation, response)?;
        parse_repository_refs_json(&body)
            .map_err(|message| RemoteError::Protocol { operation, message })
    })
}

pub(crate) fn list_repository_commits(
    client: &BrowserRemoteClient,
    revision: &str,
    limit: usize,
) -> impl Future<Output = Result<Vec<RepositoryCommit>, RemoteError>> + Send {
    send_future(async move {
        let (repository_path, _) = client.repository_display()?;
        let mut url = super::endpoint(&client.base, &format!("{repository_path}/commits"))?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("ref", revision);
            if limit > 0 {
                query.append_pair("limit", &limit.to_string());
            }
        }
        let operation = String::from("list repository commits");
        let response = request(
            &operation,
            "GET",
            &url,
            &[("accept", "application/json")],
            None,
        )
        .await?;
        let body = ensure_success(&operation, response)?;
        parse_repository_commits_json(&body)
            .map_err(|message| RemoteError::Protocol { operation, message })
    })
}
