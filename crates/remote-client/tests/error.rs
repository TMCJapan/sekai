//! Public error surface formatting for remote clients.

use sekai_remote_client::RemoteError;

#[test]
fn every_variant_has_a_stable_message() {
    let remote = "https://remote.example";
    let cases = [
        (
            RemoteError::MissingRepository,
            "remote client has no repository configured",
        ),
        (
            RemoteError::InvalidBaseUri {
                message: "missing host".to_owned(),
            },
            "invalid remote base URI: missing host",
        ),
        (
            RemoteError::NotLoggedIn {
                remote: remote.into(),
            },
            "not logged in to https://remote.example; run `sekai auth login --remote https://remote.example`",
        ),
        (
            RemoteError::ExpiredCredential {
                remote: remote.into(),
                expires_at: "2026-12-16T00:00:00Z".to_owned(),
            },
            "the stored credential for https://remote.example expired at 2026-12-16T00:00:00Z; run `sekai auth login --remote https://remote.example` again",
        ),
        (
            RemoteError::Unreachable {
                operation: "list_refs".to_owned(),
                target: "https://remote.example/v1/repos/org/repo".to_owned(),
                detail: "connection refused".to_owned(),
            },
            "list_refs failed to reach https://remote.example/v1/repos/org/repo: connection refused",
        ),
        (
            RemoteError::Protocol {
                operation: "get_commits".to_owned(),
                message: "missing commit payload".to_owned(),
            },
            "get_commits missing commit payload",
        ),
        (
            RemoteError::Local {
                message: "store is read-only".to_owned(),
            },
            "store is read-only",
        ),
    ];

    for (error, expected) in cases {
        assert_eq!(error.to_string(), expected);
    }
}

#[test]
fn http_errors_include_the_optional_code() {
    assert_eq!(
        RemoteError::Http {
            operation: "create_repo".to_owned(),
            status: 409,
            code: Some("repo_exists".to_owned()),
            message: "repository already exists".to_owned(),
        }
        .to_string(),
        "create_repo failed (HTTP 409): repository already exists (repo_exists)"
    );
    assert_eq!(
        RemoteError::Http {
            operation: "list_refs".to_owned(),
            status: 503,
            code: None,
            message: "service unavailable".to_owned(),
        }
        .to_string(),
        "list_refs failed (HTTP 503): service unavailable"
    );
}

#[test]
fn remote_error_implements_the_error_trait() {
    fn assert_error<E: core::error::Error + Send + Sync + 'static>() {}
    assert_error::<RemoteError>();
}
