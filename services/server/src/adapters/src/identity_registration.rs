//! Optional one-shot ZITADEL application registration, never a runtime login dependency.
//! The administrator explicitly supplies a project-scoped credential for this command only.
use std::{
    error::Error,
    fmt,
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
    time::Duration,
};

use openidconnect::reqwest;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::oidc::OidcConfig;

const API_PREFIX: &str = "/zitadel.application.v2.ApplicationService/";
const MAX_RESPONSE_BYTES: usize = 65_536;
const LIST_LIMIT: usize = 10;
const APP_NAME: &str = "Remote Device Commander";

/// Sanitized provisioning outcome; never includes an administrative credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistrationError {
    /// Untrusted project/issuer/origin or invalid operator input.
    InvalidInput,
    /// No proof of permission, malformed identity-provider data or transport error.
    ProviderUnavailable,
    /// Duplicate, unauthorized, non-compliant, or already differently configured registration.
    Conflict,
    /// Cannot safely install the public-only configuration file.
    FileUnavailable,
}
impl fmt::Display for RegistrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Self::InvalidInput => "invalid identity registration settings",
                Self::ProviderUnavailable => "identity provider registration request failed",
                Self::Conflict => "existing identity application/configuration does not match RDC",
                Self::FileUnavailable => "identity configuration cannot be safely installed",
            }
        )
    }
}
impl Error for RegistrationError {}

/// Existing project and browser origin approved for this single registration action.
pub struct RegistrationSpec {
    issuer: String,
    origin: String,
    project_id: String,
    application_name: String,
}
impl RegistrationSpec {
    /// Checks every operator-provided input without creating a project or any user account.
    ///
    /// # Errors
    /// Invalid origins and ambiguous/unsafe project IDs are rejected.
    pub fn new(issuer: &str, origin: &str, project_id: &str) -> Result<Self, RegistrationError> {
        // The client ID is issued by the provider later; this placeholder only
        // exercises the same authority/origin validation used at runtime.
        OidcConfig::new(issuer.into(), "pending-registration".into(), origin.into())
            .map_err(|_| RegistrationError::InvalidInput)?;
        if project_id.is_empty()
            || project_id.len() > 128
            || !project_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(RegistrationError::InvalidInput);
        }
        let hostname = openidconnect::url::Url::parse(origin)
            .ok()
            .and_then(|value| value.host_str().map(str::to_owned))
            .ok_or(RegistrationError::InvalidInput)?;
        Ok(Self {
            issuer: issuer.into(),
            origin: origin.into(),
            project_id: project_id.into(),
            application_name: format!("{APP_NAME} ({hostname})"),
        })
    }

    fn callback(&self) -> String {
        format!("{}/auth/callback", self.origin)
    }
    fn logout_redirect(&self) -> String {
        format!("{}/devices", self.origin)
    }
    fn list_request(&self) -> Value {
        json!({
            "pagination": {"limit": LIST_LIMIT},
            "filters": [
                {"projectIdFilter": {"projectId": self.project_id}},
                {"nameFilter": {"name": self.application_name}},
            ],
        })
    }
    fn create_request(&self) -> Value {
        json!({
            "projectId": self.project_id,
            "name": self.application_name,
            "oidcConfiguration": {
                "redirectUris": [self.callback()],
                "postLogoutRedirectUris": [self.logout_redirect()],
                "responseTypes": ["OIDC_RESPONSE_TYPE_CODE"],
                "grantTypes": ["OIDC_GRANT_TYPE_AUTHORIZATION_CODE"],
                "applicationType": "OIDC_APP_TYPE_WEB",
                "authMethodType": "OIDC_AUTH_METHOD_TYPE_NONE",
                "developmentMode": false,
                "idTokenRoleAssertion": true,
                "accessTokenRoleAssertion": false,
            },
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OidcApplication {
    client_id: String,
    redirect_uris: Vec<String>,
    response_types: Vec<String>,
    grant_types: Vec<String>,
    application_type: String,
    auth_method_type: String,
    #[serde(default)]
    development_mode: bool,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListedApplication {
    application_id: String,
    project_id: String,
    name: String,
    state: String,
    oidc_configuration: Option<OidcApplication>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pagination {
    total_result: Value,
}
#[derive(Deserialize)]
struct Applications {
    applications: Vec<ListedApplication>,
    pagination: Pagination,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApplicationReply {
    application: ListedApplication,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateReply {
    application_id: String,
    oidc_configuration: Option<CreatedOidc>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreatedOidc {
    client_id: String,
    #[serde(default)]
    non_compliant: bool,
}

fn validated_application(
    app: ListedApplication,
    spec: &RegistrationSpec,
) -> Result<OidcConfig, RegistrationError> {
    if app.name != spec.application_name
        || app.project_id != spec.project_id
        || app.state != "APPLICATION_STATE_ACTIVE"
        || app.application_id.is_empty()
    {
        return Err(RegistrationError::Conflict);
    }
    let oidc = app.oidc_configuration.ok_or(RegistrationError::Conflict)?;
    if oidc.redirect_uris != [spec.callback()]
        || oidc.response_types != ["OIDC_RESPONSE_TYPE_CODE"]
        || oidc.grant_types != ["OIDC_GRANT_TYPE_AUTHORIZATION_CODE"]
        || oidc.application_type != "OIDC_APP_TYPE_WEB"
        || oidc.auth_method_type != "OIDC_AUTH_METHOD_TYPE_NONE"
        || oidc.development_mode
    {
        return Err(RegistrationError::Conflict);
    }
    OidcConfig::new(spec.issuer.clone(), oidc.client_id, spec.origin.clone())
        .map_err(|_| RegistrationError::Conflict)
}

fn selected_application(
    mut response: Applications,
    spec: &RegistrationSpec,
) -> Result<Option<ListedApplication>, RegistrationError> {
    let total = response
        .pagination
        .total_result
        .as_u64()
        .or_else(|| {
            response
                .pagination
                .total_result
                .as_str()
                .and_then(|value| value.parse::<u64>().ok())
        })
        .ok_or(RegistrationError::ProviderUnavailable)?;
    if total > 1 || u64::try_from(response.applications.len()).ok() != Some(total) {
        return Err(RegistrationError::Conflict);
    }
    let app = response.applications.pop();
    if app
        .as_ref()
        .is_some_and(|app| app.name != spec.application_name || app.project_id != spec.project_id)
    {
        return Err(RegistrationError::Conflict);
    }
    Ok(app)
}

/// Transient project-scoped ZITADEL API client. Never persisted in application state.
pub struct ZitadelRegistrar {
    client: reqwest::Client,
}
impl ZitadelRegistrar {
    /// Creates a TLS-only client that will not follow provider redirects.
    ///
    /// # Errors
    /// Client construction errors fail closed.
    pub fn new() -> Result<Self, RegistrationError> {
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| RegistrationError::ProviderUnavailable)?;
        Ok(Self { client })
    }

    async fn call<T: DeserializeOwned>(
        &self,
        spec: &RegistrationSpec,
        token: &str,
        operation: &str,
        body: &Value,
    ) -> Result<T, RegistrationError> {
        let url = format!("{}{API_PREFIX}{operation}", spec.issuer);
        let request_body = serde_json::to_vec(body).map_err(|_| RegistrationError::InvalidInput)?;
        let mut response = self
            .client
            .post(url)
            .header("Connect-Protocol-Version", "1")
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .bearer_auth(token)
            .body(request_body)
            .send()
            .await
            .map_err(|_| RegistrationError::ProviderUnavailable)?;
        if !response.status().is_success() {
            return Err(RegistrationError::ProviderUnavailable);
        }
        let mut payload = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| RegistrationError::ProviderUnavailable)?
        {
            if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(payload.len()) {
                return Err(RegistrationError::ProviderUnavailable);
            }
            payload.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&payload).map_err(|_| RegistrationError::ProviderUnavailable)
    }

    /// Reuses exactly matching public clients and only creates an application
    /// when no such name exists in the selected project. No user or role changes.
    ///
    /// # Errors
    /// Conflicts, ambiguous listings, provider failures and malformed claims fail closed.
    pub async fn ensure_client(
        &self,
        spec: &RegistrationSpec,
        admin_token: &str,
        previously_configured_client_id: Option<&str>,
    ) -> Result<OidcConfig, RegistrationError> {
        if admin_token.is_empty()
            || admin_token.len() > 8_192
            || admin_token.chars().any(char::is_whitespace)
        {
            return Err(RegistrationError::InvalidInput);
        }
        let existing: Applications = self
            .call(spec, admin_token, "ListApplications", &spec.list_request())
            .await?;
        if let Some(found) = selected_application(existing, spec)? {
            let expected_application_id = found.application_id.clone();
            let details: ApplicationReply = self
                .call(
                    spec,
                    admin_token,
                    "GetApplication",
                    &json!({"applicationId":found.application_id}),
                )
                .await?;
            if details.application.application_id != expected_application_id {
                return Err(RegistrationError::Conflict);
            }
            let verified = validated_application(details.application, spec)?;
            if previously_configured_client_id.is_some_and(|id| id != verified.client_id()) {
                return Err(RegistrationError::Conflict);
            }
            return Ok(verified);
        }
        if previously_configured_client_id.is_some() {
            // A missing provider application cannot silently be replaced with a new client ID.
            return Err(RegistrationError::Conflict);
        }
        let created: CreateReply = self
            .call(
                spec,
                admin_token,
                "CreateApplication",
                &spec.create_request(),
            )
            .await?;
        if created.application_id.is_empty()
            || created
                .oidc_configuration
                .as_ref()
                .is_none_or(|oidc| oidc.client_id.is_empty() || oidc.non_compliant)
        {
            return Err(RegistrationError::ProviderUnavailable);
        }
        let expected_application_id = created.application_id.clone();
        let details: ApplicationReply = self
            .call(
                spec,
                admin_token,
                "GetApplication",
                &json!({"applicationId":created.application_id}),
            )
            .await?;
        if details.application.application_id != expected_application_id {
            return Err(RegistrationError::Conflict);
        }
        let verified = validated_application(details.application, spec)?;
        if created
            .oidc_configuration
            .as_ref()
            .map(|oidc| oidc.client_id.as_str())
            != Some(verified.client_id())
        {
            return Err(RegistrationError::Conflict);
        }
        Ok(verified)
    }
}

/// Installs validated public configuration without replacing any existing file.
/// The provider administrator credential is never written to disk by RDC.
///
/// # Errors
/// Rejects unsafe existing paths, conflicting client IDs, and filesystem failures.
pub fn install_public_config(path: &Path, config: &OidcConfig) -> Result<bool, RegistrationError> {
    if path.exists() || fs::symlink_metadata(path).is_ok() {
        let info = fs::symlink_metadata(path).map_err(|_| RegistrationError::FileUnavailable)?;
        if !info.file_type().is_file() {
            return Err(RegistrationError::Conflict);
        }
        let previous = OidcConfig::from_file(path).map_err(|_| RegistrationError::Conflict)?;
        if previous.issuer() == config.issuer()
            && previous.client_id() == config.client_id()
            && previous.origin() == config.origin()
        {
            return Ok(false);
        }
        return Err(RegistrationError::Conflict);
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or(RegistrationError::InvalidInput)?;
    fs::create_dir_all(parent).map_err(|_| RegistrationError::FileUnavailable)?;
    let temporary = parent.join(format!(".rdc-identity-{}.tmp", uuid::Uuid::new_v4()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let content = config
        .to_file_bytes()
        .map_err(|_| RegistrationError::FileUnavailable)?;
    let write_result = (|| -> Result<(), RegistrationError> {
        let mut file = options
            .open(&temporary)
            .map_err(|_| RegistrationError::FileUnavailable)?;
        file.write_all(&content)
            .map_err(|_| RegistrationError::FileUnavailable)?;
        file.sync_all()
            .map_err(|_| RegistrationError::FileUnavailable)?;
        fs::hard_link(&temporary, path).map_err(|_| RegistrationError::Conflict)?;
        Ok(())
    })();
    let _ = fs::remove_file(&temporary);
    write_result.map(|()| true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reusing_an_existing_application_never_changes_its_callback() -> Result<(), Box<dyn Error>> {
        let spec =
            RegistrationSpec::new("https://auth.example", "https://rdc.example", "old-project")?;
        let application: ListedApplication = serde_json::from_value(json!({
            "applicationId": "app-123", "projectId":"old-project",
            "name":"Remote Device Commander (rdc.example)", "state":"APPLICATION_STATE_ACTIVE",
            "oidcConfiguration": {
                "clientId":"issued-id", "redirectUris":["https://rdc.example/auth/callback"],
                "responseTypes":["OIDC_RESPONSE_TYPE_CODE"],
                "grantTypes":["OIDC_GRANT_TYPE_AUTHORIZATION_CODE"],
                "applicationType":"OIDC_APP_TYPE_WEB", "authMethodType":"OIDC_AUTH_METHOD_TYPE_NONE",
                "developmentMode":false
            }
        }))?;
        let original = serde_json::to_value(spec.create_request())?;
        let config = validated_application(application, &spec)?;
        assert_eq!(config.client_id(), "issued-id");
        assert_eq!(config.origin(), "https://rdc.example");
        assert_eq!(original["oidcConfiguration"]["developmentMode"], false);
        assert_eq!(
            original["oidcConfiguration"]["authMethodType"],
            "OIDC_AUTH_METHOD_TYPE_NONE"
        );
        assert_eq!(
            original["oidcConfiguration"]["grantTypes"],
            json!(["OIDC_GRANT_TYPE_AUTHORIZATION_CODE"])
        );
        Ok(())
    }

    #[test]
    fn mismatched_registration_or_ambiguous_list_fails_closed() -> Result<(), Box<dyn Error>> {
        let spec = RegistrationSpec::new("https://auth.example", "https://rdc.example", "project")?;
        let apps: Applications = serde_json::from_value(json!({
            "applications":[], "pagination":{"totalResult":"2"}
        }))?;
        assert!(matches!(
            selected_application(apps, &spec),
            Err(RegistrationError::Conflict)
        ));
        let invalid: ListedApplication = serde_json::from_value(json!({
            "applicationId":"app", "projectId":"project",
            "name":"Remote Device Commander (rdc.example)", "state":"APPLICATION_STATE_ACTIVE",
            "oidcConfiguration": {
                "clientId":"issued", "redirectUris":["https://elsewhere.example/callback"],
                "responseTypes":["OIDC_RESPONSE_TYPE_CODE"],
                "grantTypes":["OIDC_GRANT_TYPE_AUTHORIZATION_CODE"],
                "applicationType":"OIDC_APP_TYPE_WEB", "authMethodType":"OIDC_AUTH_METHOD_TYPE_NONE"
            }
        }))?;
        assert!(matches!(
            validated_application(invalid, &spec),
            Err(RegistrationError::Conflict)
        ));
        assert!(
            RegistrationSpec::new("http://auth.example", "https://rdc.example", "project").is_err()
        );
        assert!(
            RegistrationSpec::new("https://auth.example", "https://rdc.example", "../project")
                .is_err()
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn public_config_rejects_symlinks_without_replacing_their_targets() -> Result<(), Box<dyn Error>>
    {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir()?;
        let target = temp.path().join("unrelated.json");
        let link = temp.path().join("identity.json");
        std::fs::write(&target, b"unrelated")?;
        symlink(&target, &link)?;
        let config = OidcConfig::new(
            "https://auth.example".into(),
            "registered".into(),
            "https://rdc.example".into(),
        )?;
        assert!(matches!(
            install_public_config(&link, &config),
            Err(RegistrationError::Conflict)
        ));
        assert_eq!(std::fs::read(&target)?, b"unrelated");
        Ok(())
    }

    #[test]
    fn public_local_config_is_idempotent_and_cannot_be_replaced() -> Result<(), Box<dyn Error>> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("identity.json");
        let config = OidcConfig::new(
            "https://auth.example".into(),
            "client-id".into(),
            "https://rdc.example".into(),
        )?;
        assert!(install_public_config(&path, &config)?);
        assert!(!install_public_config(&path, &config)?);
        let different = OidcConfig::new(
            "https://auth.example".into(),
            "other".into(),
            "https://rdc.example".into(),
        )?;
        assert!(matches!(
            install_public_config(&path, &different),
            Err(RegistrationError::Conflict)
        ));
        Ok(())
    }
}
