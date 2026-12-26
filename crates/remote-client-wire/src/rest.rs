//! REST resource JSON decoding shared by the remote clients (ADR-0041).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::str::FromStr;

use sekai_remote_client::protocol::{HASH_ALGORITHM, PROTOCOL_VERSION};
use sekai_remote_client::{RemoteRef, RepoRecord, RepoSummary, RepositoryCommit, RepositoryRef};
use sekai_util::{CommitId, Ref, RefName, RepoName};
use serde::Deserialize;

use crate::WireError;

/// Raw advertisement envelope (`GET {base}/info/refs`).
#[derive(Debug, Deserialize)]
struct Advertisement {
    #[serde(default)]
    protocol: Option<u32>,
    #[serde(default)]
    hash: Option<String>,
    #[serde(default)]
    active: Option<String>,
    #[serde(default)]
    refs: Vec<RawRef>,
}

/// Raw advertised ref entry.
#[derive(Debug, Deserialize)]
struct RawRef {
    name: String,
    commit: String,
    #[serde(default)]
    active: bool,
    #[serde(default)]
    kind: Option<String>,
}

/// Decode and validate a ref advertisement JSON body.
pub fn parse_advertisement_json(body: &[u8]) -> Result<Vec<RemoteRef>, WireError> {
    let advertisement: Advertisement =
        serde_json::from_slice(body).map_err(|err| format!("got an unreadable response: {err}"))?;
    parse_advertisement(advertisement)
        .map_err(|message| format!("got an invalid advertisement: {message}"))
}

/// Validate and normalize an advertisement.
fn parse_advertisement(advertisement: Advertisement) -> Result<Vec<RemoteRef>, WireError> {
    let Advertisement {
        protocol,
        hash,
        active,
        refs: raw_refs,
    } = advertisement;
    if let Some(protocol) = protocol
        && protocol != PROTOCOL_VERSION
    {
        return Err(format!(
            "unsupported remote protocol {protocol}; this client speaks protocol {PROTOCOL_VERSION}"
        ));
    }
    if let Some(hash) = hash.as_deref()
        && hash != HASH_ALGORITHM
    {
        return Err(format!("unsupported remote hash algorithm {hash:?}"));
    }
    let advertised_active = active
        .as_deref()
        .map(|raw| {
            normalize_ref_name(raw, None)
                .map_err(|message| format!("invalid active ref name {raw:?}: {message}"))
        })
        .transpose()?;
    let mut refs = Vec::with_capacity(raw_refs.len());
    for raw in raw_refs {
        let name = normalize_ref_name(&raw.name, raw.kind.as_deref())
            .map_err(|message| format!("invalid advertised ref name {:?}: {message}", raw.name))?;
        let commit = CommitId::from_str(&raw.commit).map_err(|err| {
            format!(
                "invalid commit id {:?} for advertised ref {name}: {err}",
                raw.commit
            )
        })?;
        refs.push(RemoteRef {
            active: raw.active || advertised_active.as_ref() == Some(&name),
            name,
            commit,
        });
    }
    Ok(refs)
}

fn normalize_ref_name(raw: &str, kind: Option<&str>) -> Result<Ref, WireError> {
    match Ref::from_full(raw) {
        Ok(full) => return Ok(full),
        Err(err) if raw.starts_with("refs/") => {
            return Err(format!("invalid full ref name {raw:?}: {err}"));
        }
        Err(_) => {}
    }
    if let Some(rest) = raw.strip_prefix("heads/") {
        return RefName::parse(rest)
            .map(Ref::branch)
            .map_err(|err| err.to_string());
    }
    if let Some(rest) = raw.strip_prefix("tags/") {
        return RefName::parse(rest)
            .map(Ref::tag)
            .map_err(|err| err.to_string());
    }
    if let Some(rest) = raw.strip_prefix("remotes/") {
        return RefName::parse(rest)
            .map(Ref::remote)
            .map_err(|err| err.to_string());
    }
    let short = RefName::parse(raw).map_err(|err| err.to_string())?;
    let kind = kind.map(str::to_ascii_lowercase);
    let is_tag = matches!(kind.as_deref(), Some("tag" | "tags"));
    // A short advertisement name defaults to a branch: the active ref in
    // the ADR example is spelled `main`, and hosted refs that carry tags
    // spell them fully (`refs/tags/v1`).
    if is_tag {
        Ok(Ref::tag(short))
    } else if matches!(kind.as_deref(), Some("remote" | "remotes")) {
        Ok(Ref::remote(short))
    } else {
        Ok(Ref::branch(short))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepositoryRefJson {
    name: String,
    commit: String,
    created_at_ms: i64,
}

/// Decode a `GET .../refs` history listing body.
pub fn parse_repository_refs_json(body: &[u8]) -> Result<Vec<RepositoryRef>, WireError> {
    let rows: Vec<RepositoryRefJson> =
        serde_json::from_slice(body).map_err(|err| format!("got an unreadable response: {err}"))?;
    rows.into_iter()
        .map(|row| {
            let name = Ref::from_full(&row.name).map_err(|err| {
                format!(
                    "got an invalid ref listing: invalid ref name {:?}: {err}",
                    row.name
                )
            })?;
            let commit = CommitId::from_str(&row.commit).map_err(|err| {
                format!(
                    "got an invalid ref listing: invalid commit id {:?} for ref {name}: {err}",
                    row.commit
                )
            })?;
            let created_at_ms = u64::try_from(row.created_at_ms).map_err(|_| {
                format!("got an invalid ref listing: negative timestamp for ref {name}")
            })?;
            Ok(RepositoryRef {
                name,
                commit,
                created_at_ms,
            })
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepositoryCommitJson {
    id: String,
    created_at_ms: i64,
}

/// Decode a `GET .../commits` history listing body.
pub fn parse_repository_commits_json(body: &[u8]) -> Result<Vec<RepositoryCommit>, WireError> {
    let rows: Vec<RepositoryCommitJson> =
        serde_json::from_slice(body).map_err(|err| format!("got an unreadable response: {err}"))?;
    rows.into_iter()
        .map(|row| {
            let id = CommitId::from_str(&row.id).map_err(|err| {
                format!(
                    "got an invalid commit history: invalid commit id {:?}: {err}",
                    row.id
                )
            })?;
            let created_at_ms = u64::try_from(row.created_at_ms).map_err(|_| {
                format!("got an invalid commit history: negative timestamp for commit {id}")
            })?;
            Ok(RepositoryCommit { id, created_at_ms })
        })
        .collect()
}

#[derive(Deserialize)]
struct RepoRecordJson {
    organization: String,
    name: String,
    #[serde(default)]
    description: Option<String>,
    created: bool,
}

#[derive(Deserialize)]
struct RepoSummaryJson {
    organization: String,
    name: String,
    #[serde(default)]
    description: Option<String>,
}

fn repo_names_from_json(organization: &str, name: &str) -> Result<(RepoName, RepoName), String> {
    let organization = RepoName::parse(organization)
        .map_err(|err| format!("invalid organization {organization:?}: {err}"))?;
    let name =
        RepoName::parse(name).map_err(|err| format!("invalid repository name {name:?}: {err}"))?;
    Ok((organization, name))
}

/// Decode a `POST /v1/repos` repository record body.
pub fn parse_repo_record_json(body: &[u8]) -> Result<RepoRecord, WireError> {
    let record: RepoRecordJson =
        serde_json::from_slice(body).map_err(|err| format!("got an unreadable response: {err}"))?;
    let (organization, name) = repo_names_from_json(&record.organization, &record.name)
        .map_err(|message| format!("got an invalid repository record: {message}"))?;
    Ok(RepoRecord {
        organization,
        name,
        description: record.description,
        created: record.created,
    })
}

/// Decode a `GET /v1/repos` repository listing body.
pub fn parse_repo_summaries_json(body: &[u8]) -> Result<Vec<RepoSummary>, WireError> {
    let records: Vec<RepoSummaryJson> =
        serde_json::from_slice(body).map_err(|err| format!("got an unreadable response: {err}"))?;
    records
        .into_iter()
        .map(|record| {
            let (organization, name) = repo_names_from_json(&record.organization, &record.name)
                .map_err(|message| format!("got an invalid repository summary: {message}"))?;
            Ok(RepoSummary {
                organization,
                name,
                description: record.description,
            })
        })
        .collect()
}

#[derive(Deserialize)]
struct RemoteErrorBody {
    code: String,
    message: String,
}

/// Decode an error response body into its `{code, message}` pair, when the
/// body carries that shape.
pub fn parse_error_body(body: &str) -> Option<(String, String)> {
    serde_json::from_str::<RemoteErrorBody>(body)
        .ok()
        .map(|error| (error.code, error.message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn honors_the_envelope_active_ref() {
        let body = br#"{
            "protocol": 2,
            "hash": "blake3-256",
            "active": "main",
            "refs": [
                {"name": "main", "commit": "0101010101010101010101010101010101010101010101010101010101010101", "active": false, "kind": null},
                {"name": "other", "commit": "0202020202020202020202020202020202020202020202020202020202020202", "active": false, "kind": null},
                {"name": "dev", "commit": "0303030303030303030303030303030303030303030303030303030303030303", "active": true, "kind": null}
            ]
        }"#;
        let refs = parse_advertisement_json(body).unwrap();
        assert_eq!(
            refs.iter().map(|r| r.active).collect::<Vec<_>>(),
            [true, false, true]
        );
        assert_eq!(refs[0].name, Ref::branch(RefName::parse("main").unwrap()));
    }

    #[test]
    fn rejects_malformed_full_ref_names() {
        for name in [
            "refs/heads/HEAD",
            "refs/tags/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ] {
            let body = format!(
                r#"{{"refs":[{{"name":"{name}","commit":"{}"}}]}}"#,
                "01".repeat(32)
            );
            let err = parse_advertisement_json(body.as_bytes()).unwrap_err();
            assert!(err.contains("invalid"), "{name}: {err}");
        }
    }

    #[test]
    fn decodes_history_listings_and_rejects_invalid_rows() {
        let refs = parse_repository_refs_json(
            br#"[{"name":"refs/heads/main","commit":"0101010101010101010101010101010101010101010101010101010101010101","createdAtMs":7}]"#,
        )
        .unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].name, Ref::branch(RefName::parse("main").unwrap()));
        assert_eq!(refs[0].created_at_ms, 7);

        let commits = parse_repository_commits_json(
            br#"[{"id":"0202020202020202020202020202020202020202020202020202020202020202","createdAtMs":8}]"#,
        )
        .unwrap();
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].created_at_ms, 8);

        assert!(
            parse_repository_refs_json(br#"[{"name":"bad ref","commit":"00","createdAtMs":1}]"#)
                .is_err()
        );
        assert!(parse_repository_commits_json(br#"[{"id":"zz","createdAtMs":1}]"#).is_err());
    }

    #[test]
    fn decodes_repository_records_and_listings() {
        let record = parse_repo_record_json(
            br#"{"organization":"my-org","name":"my-project","description":null,"created":true}"#,
        )
        .unwrap();
        assert_eq!(record.organization.as_str(), "my-org");
        assert_eq!(record.name.as_str(), "my-project");
        assert!(record.created);

        let summaries = parse_repo_summaries_json(
            br#"[{"organization":"o1","name":"r1","description":"d"},{"organization":"o2","name":"r2"}]"#,
        )
        .unwrap();
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[0].description.as_deref(), Some("d"));
        assert!(
            parse_repo_record_json(br#"{"organization":"bad org","name":"repo","created":true}"#)
                .is_err()
        );
        assert!(
            parse_repo_summaries_json(br#"[{"organization":"my-org","name":"../escape"}]"#)
                .is_err()
        );
    }
}
