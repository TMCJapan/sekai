//! Wire types for `/api/auth`, shaped for the static site's TypeScript
//! client. `User` and `Identity` double as D1 rows: serde reads the
//! `snake_case` columns and 16-byte BLOB ids and writes the `camelCase`
//! JSON the site consumes, so a resource has one shape, not two.

use serde::{Deserialize, Serialize, Serializer};
use uuid::Uuid;

/// A signed-in account. The profile fields are cached from the provider
/// used at the latest sign-in.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct User {
    /// Canonical UUID string of the 16-byte `users.id`.
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    pub id: Uuid,
    pub display_name: String,
    pub avatar_url: Option<String>,
    #[serde(serialize_with = "serialize_iso")]
    pub created_at: i64,
}

/// One credential attached to an account. A user may have several.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct Identity {
    pub provider: String,
    /// Presentation label derived from `provider`; filled by the handler.
    #[serde(skip_deserializing)]
    pub provider_label: String,
    pub username: Option<String>,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
    #[serde(rename(deserialize = "created_at"), serialize_with = "serialize_iso")]
    pub linked_at: i64,
}

/// A row of the `sessions` table. The raw `user_agent` never reaches the
/// wire; [`SessionSummary`] exposes best-effort labels instead.
#[derive(Debug, Deserialize)]
pub struct SessionRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    pub id: Uuid,
    pub created_at: i64,
    pub last_seen_at: i64,
    pub expires_at: i64,
    pub user_agent: Option<String>,
}

/// One browser session. Several belong to the same user at once.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    /// Canonical UUID string of the 16-byte `sessions.id`, usable with
    /// `DELETE /api/auth/sessions/:id`.
    pub id: Uuid,
    pub current: bool,
    pub browser: Option<String>,
    pub os: Option<String>,
    #[serde(serialize_with = "serialize_iso")]
    pub created_at: i64,
    #[serde(serialize_with = "serialize_iso")]
    pub last_seen_at: i64,
    #[serde(serialize_with = "serialize_iso")]
    pub expires_at: i64,
}

impl SessionSummary {
    pub fn new(row: &SessionRow, current_id: &Uuid) -> Self {
        let (browser, os) = device_labels(row.user_agent.as_deref());
        Self {
            id: row.id,
            current: row.id == *current_id,
            browser,
            os,
            created_at: row.created_at,
            last_seen_at: row.last_seen_at,
            expires_at: row.expires_at,
        }
    }
}

/// `GET /api/auth/session`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionResponse {
    pub user: Option<User>,
    pub identities: Vec<Identity>,
}

/// `GET /api/auth/sessions`.
#[derive(Debug, Serialize)]
pub struct SessionsResponse {
    pub sessions: Vec<SessionSummary>,
}

/// `POST /api/auth/logout` and the per-session revoke response. `current`
/// tells the client whether it just revoked its own session.
#[derive(Debug, Serialize)]
pub struct OkResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<bool>,
}

/// Error envelope shared by the auth endpoints. The site maps `error` to a
/// localized message.
#[derive(Debug, Serialize)]
pub struct ErrorBody {
    pub error: &'static str,
}

/// `POST /api/auth/device/start` request body. The client label is shown on
/// the approval page and recorded as the CLI session's user agent.
#[derive(Debug, Deserialize)]
pub struct DeviceStartRequest {
    #[serde(default)]
    pub client: Option<String>,
}

/// `POST /api/auth/device/start` response: the RFC 8628 device-flow grant
/// parameters, camelCase like the rest of `/api/auth`. `expires_in` and
/// `interval` are seconds.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceStartResponse {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: String,
    pub expires_in: i64,
    pub interval: i64,
}

/// `POST /api/auth/device/approve` request body.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceApproveRequest {
    pub user_code: String,
}

/// `POST /api/auth/device/token` request body.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceTokenRequest {
    pub device_code: String,
}

/// `POST /api/auth/device/token` success: one fresh session for the CLI,
/// revocable on the account page like any browser session.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceTokenResponse {
    pub token: String,
    #[serde(serialize_with = "serialize_iso")]
    pub expires_at: i64,
    pub user: User,
}

/// Presentation label for a provider id; never a security decision.
pub fn provider_label(provider: &str) -> &'static str {
    match provider {
        "discord" => "Discord",
        "github" => "GitHub",
        _ => "Unknown",
    }
}

/// Render Unix millis as the RFC 3339 UTC string the site's `Date` parses.
/// jiff formats in pure Rust, so the wire shape is testable off-worker.
// serde's `serialize_with` contract passes the field by reference.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn serialize_iso<S: Serializer>(millis: &i64, serializer: S) -> Result<S::Ok, S::Error> {
    let timestamp =
        jiff::Timestamp::from_millisecond(*millis).map_err(serde::ser::Error::custom)?;
    serializer.serialize_str(&timestamp.to_string())
}

/// Best-effort device labels for the account page; never a security
/// decision. Order matters: a specific hint must precede the generic one
/// its user agent also contains (Edge before Chrome, Android before Linux).
/// A CLI session carries `sekai-cli/<version> (<os>)` as its user agent.
const BROWSER_HINTS: &[(&str, &str)] = &[
    ("sekai-cli/", "sekai CLI"),
    ("Edg/", "Edge"),
    ("OPR/", "Opera"),
    ("Opera", "Opera"),
    ("Firefox/", "Firefox"),
    ("FxiOS", "Firefox"),
    ("CriOS", "Chrome"),
    ("Chrome/", "Chrome"),
    ("Safari/", "Safari"),
];

const OS_HINTS: &[(&str, &str)] = &[
    ("Windows NT", "Windows"),
    ("Windows", "Windows"),
    ("Android", "Android"),
    ("iPhone", "iOS"),
    ("iPad", "iOS"),
    ("iPod", "iOS"),
    ("iOS", "iOS"),
    ("CrOS", "ChromeOS"),
    ("Mac OS X", "macOS"),
    ("Macintosh", "macOS"),
    ("macOS", "macOS"),
    ("Linux", "Linux"),
];

fn device_labels(user_agent: Option<&str>) -> (Option<String>, Option<String>) {
    fn label(hints: &[(&str, &str)], user_agent: &str) -> Option<String> {
        hints
            .iter()
            .find(|(hint, _)| user_agent.contains(hint))
            .map(|(_, name)| (*name).to_owned())
    }
    let Some(user_agent) = user_agent else {
        return (None, None);
    };
    (
        label(BROWSER_HINTS, user_agent),
        label(OS_HINTS, user_agent),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The 16-byte BLOB form D1 returns, as a JSON array.
    const ID_BYTES: &str = "[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16]";
    const ID_STRING: &str = "01020304-0506-0708-090a-0b0c0d0e0f10";

    #[test]
    fn reads_a_user_row_and_writes_the_wire_shape() {
        let user: User = serde_json::from_str(&format!(
            r#"{{"id":{ID_BYTES},"display_name":"topi","avatar_url":null,"created_at":0}}"#
        ))
        .unwrap();
        assert_eq!(
            serde_json::to_string(&user).unwrap(),
            format!(
                r#"{{"id":"{ID_STRING}","displayName":"topi","avatarUrl":null,"createdAt":"1970-01-01T00:00:00Z"}}"#
            )
        );
    }

    #[test]
    fn reads_an_identity_row_and_writes_the_wire_shape() {
        let mut identity: Identity = serde_json::from_str(
            r#"{"provider":"discord","username":"topi","display_name":null,"avatar_url":null,"created_at":1700000000000}"#,
        )
        .unwrap();
        identity.provider_label = provider_label(&identity.provider).to_owned();
        assert_eq!(
            serde_json::to_string(&identity).unwrap(),
            r#"{"provider":"discord","providerLabel":"Discord","username":"topi","displayName":null,"avatarUrl":null,"linkedAt":"2023-11-14T22:13:20Z"}"#
        );
    }

    #[test]
    fn summarizes_a_session_with_labels_and_current_flag() {
        let row: SessionRow = serde_json::from_str(&format!(
            r#"{{"id":{ID_BYTES},"created_at":0,"last_seen_at":1000,"expires_at":2000,"user_agent":"Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0 Safari/537.36"}}"#
        ))
        .unwrap();
        let summary = SessionSummary::new(&row, &row.id);
        assert_eq!(
            serde_json::to_string(&summary).unwrap(),
            format!(
                r#"{{"id":"{ID_STRING}","current":true,"browser":"Chrome","os":"Linux","createdAt":"1970-01-01T00:00:00Z","lastSeenAt":"1970-01-01T00:00:01Z","expiresAt":"1970-01-01T00:00:02Z"}}"#
            )
        );

        let other = Uuid::from_bytes([0; 16]);
        assert!(!SessionSummary::new(&row, &other).current);
    }

    #[test]
    fn labels_common_devices() {
        let (browser, os) = device_labels(Some(
            "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 Version/17.0 Mobile/15E148 Safari/604.1",
        ));
        assert_eq!(browser.as_deref(), Some("Safari"));
        assert_eq!(os.as_deref(), Some("iOS"));

        let (browser, os) = device_labels(Some(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0 Safari/537.36 Edg/140.0",
        ));
        assert_eq!(browser.as_deref(), Some("Edge"));
        assert_eq!(os.as_deref(), Some("Windows"));

        assert_eq!(device_labels(None), (None, None));
        assert_eq!(device_labels(Some("curl/8.0")), (None, None));
    }

    #[test]
    fn labels_cli_sessions() {
        let (browser, os) = device_labels(Some("sekai-cli/0.1.0 (Linux)"));
        assert_eq!(browser.as_deref(), Some("sekai CLI"));
        assert_eq!(os.as_deref(), Some("Linux"));

        let (browser, os) = device_labels(Some("sekai-cli/0.1.0 (macOS)"));
        assert_eq!(browser.as_deref(), Some("sekai CLI"));
        assert_eq!(os.as_deref(), Some("macOS"));

        let (browser, os) = device_labels(Some("sekai-cli/0.1.0 (Windows)"));
        assert_eq!(browser.as_deref(), Some("sekai CLI"));
        assert_eq!(os.as_deref(), Some("Windows"));

        // Sessions created before the OS suffix still render the browser.
        let (browser, os) = device_labels(Some("sekai-cli/0.1.0"));
        assert_eq!(browser.as_deref(), Some("sekai CLI"));
        assert_eq!(os, None);
    }

    #[test]
    fn renders_the_device_start_response() {
        let response = DeviceStartResponse {
            device_code: "device".to_owned(),
            user_code: "BCDF-GHJK".to_owned(),
            verification_uri: "https://site.example/device".to_owned(),
            verification_uri_complete: "https://site.example/device?user_code=BCDF-GHJK".to_owned(),
            expires_in: 600,
            interval: 5,
        };
        assert_eq!(
            serde_json::to_string(&response).unwrap(),
            r#"{"deviceCode":"device","userCode":"BCDF-GHJK","verificationUri":"https://site.example/device","verificationUriComplete":"https://site.example/device?user_code=BCDF-GHJK","expiresIn":600,"interval":5}"#
        );
    }

    #[test]
    fn reads_device_request_bodies() {
        let start: DeviceStartRequest =
            serde_json::from_str(r#"{"client":"sekai-cli/0.1.0"}"#).unwrap();
        assert_eq!(start.client.as_deref(), Some("sekai-cli/0.1.0"));
        let start: DeviceStartRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(start.client, None);

        let approve: DeviceApproveRequest =
            serde_json::from_str(r#"{"userCode":"BCDF-GHJK"}"#).unwrap();
        assert_eq!(approve.user_code, "BCDF-GHJK");

        let token: DeviceTokenRequest = serde_json::from_str(r#"{"deviceCode":"device"}"#).unwrap();
        assert_eq!(token.device_code, "device");
    }

    #[test]
    fn renders_the_device_token_response() {
        let user: User = serde_json::from_str(&format!(
            r#"{{"id":{ID_BYTES},"display_name":"topi","avatar_url":null,"created_at":0}}"#
        ))
        .unwrap();
        let response = DeviceTokenResponse {
            token: "session-token".to_owned(),
            expires_at: 2000,
            user,
        };
        assert_eq!(
            serde_json::to_string(&response).unwrap(),
            format!(
                r#"{{"token":"session-token","expiresAt":"1970-01-01T00:00:02Z","user":{{"id":"{ID_STRING}","displayName":"topi","avatarUrl":null,"createdAt":"1970-01-01T00:00:00Z"}}}}"#
            )
        );
    }

    #[test]
    fn labels_known_providers_only() {
        assert_eq!(provider_label("discord"), "Discord");
        assert_eq!(provider_label("github"), "GitHub");
        assert_eq!(provider_label("gitlab"), "Unknown");
    }

    #[test]
    fn renders_error_envelope() {
        assert_eq!(
            serde_json::to_string(&ErrorBody {
                error: "unauthorized",
            })
            .unwrap(),
            r#"{"error":"unauthorized"}"#
        );
    }

    #[test]
    fn skips_absent_current_flag() {
        assert_eq!(
            serde_json::to_string(&OkResponse {
                ok: true,
                current: None,
            })
            .unwrap(),
            r#"{"ok":true}"#
        );
        assert_eq!(
            serde_json::to_string(&OkResponse {
                ok: true,
                current: Some(false),
            })
            .unwrap(),
            r#"{"ok":true,"current":false}"#
        );
    }
}
