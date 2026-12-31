// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tokens of Microsoft Entra ID (Azure Active Directory) for the login to Azure SQL, with the `authentication_type` names of `mssql`.
//!
//! The server names what the token is for. A server that is not the right one must not get a token for something else, so only the name of
//! a database service is taken, and the address that gives the token is never the one that the server proposes.

use crate::context::params::Params;
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use knox_llm::http::{Http, Request};
use knox_shell::process::{find_program, output};
use knox_types::{CancellationToken, RequestOptions};
use knox_util::js;
use serde_json::Value;
use std::time::Duration;
use tokio::process::Command;
use tokio::time::timeout;
use url::Url;
use url::form_urlencoded::Serializer;

/// Only computers in Azure have this address, so that others wait for nothing.
const METADATA_LIMIT: Duration = Duration::from_secs(1);

pub(super) enum Credential {
    Token(String),
    Password {
        tenant: String,
        client: String,
        user: String,
        password: String,
    },
    Secret {
        tenant: String,
        client: String,
        secret: String,
    },
    ManagedIdentity {
        client: Option<String>,
    },
    /// The variables of the environment, the identity of the computer, and then who is signed in on the command line.
    Default {
        client: Option<String>,
    },
}

/// Where tokens come from.
pub(super) struct Places {
    pub authority: String,
    pub metadata: String,
    /// The environment; an empty variable counts as missing.
    pub variable: fn(&str) -> Option<String>,
}

impl Places {
    pub fn from_environment() -> Self {
        Self {
            authority: super::variable("AZURE_AUTHORITY_HOST").unwrap_or_else(|| "https://login.microsoftonline.com".into()),
            metadata: "http://169.254.169.254/metadata/identity/oauth2/token".into(),
            variable: super::variable,
        }
    }
}

/// The service in the name that the server gives, such as `https://database.windows.net/`.
fn resource(name: &str) -> Result<String> {
    let url = Url::parse(name).ok().filter(|url| url.scheme() == "https" && url.host_str().is_some_and(|host| host.starts_with("database.")));
    let url = url.with_context(|| format!("The server asks for a token that is not for a database: {name}"))?;
    Ok(url.origin().ascii_serialization())
}

impl Credential {
    /// `kind` is `authentication_type`.
    pub fn read(kind: &str, account: &Params) -> Result<Self> {
        let needed = |key: &str| account.text(key).with_context(|| format!("`{key}` is missing for `{kind}`"));
        let client = account.text("clientId");
        Ok(match kind.strip_prefix("azure-active-directory-") {
            Some("access-token") => Self::Token(needed("token")?),
            Some("password") => Self::Password {
                tenant: account.text("tenantId").unwrap_or_else(|| "common".into()),
                client: needed("clientId")?,
                user: needed("user")?,
                password: needed("password")?,
            },
            Some("service-principal-secret") => Self::Secret { tenant: needed("tenantId")?, client: needed("clientId")?, secret: needed("clientSecret")? },
            Some("msi-vm" | "msi-app-service") => Self::ManagedIdentity { client },
            Some("default") => Self::Default { client },
            _ => bail!("The kind of login `{kind}` is not known"),
        })
    }

    /// A token for the service that the server names.
    pub async fn token(&self, places: &Places, name: &str) -> Result<String> {
        let resource = resource(name)?;
        let token = match self {
            Self::Token(token) => Ok(token.clone()),
            Self::Password { tenant, client, user, password } => {
                let form = [("grant_type", "password"), ("client_id", client), ("username", user), ("password", password)];
                places.sign_in(tenant, &form, &resource).await
            }
            Self::Secret { tenant, client, secret } => places.sign_in_as_service(tenant, client, secret, &resource).await,
            Self::ManagedIdentity { client } => places.managed_identity(client.as_deref(), &resource).await,
            Self::Default { client } => places.whoever_is_there(client.as_deref(), &resource).await,
        };
        token.context("No token from Microsoft Entra ID")
    }
}

impl Places {
    async fn sign_in(&self, tenant: &str, form: &[(&str, &str)], resource: &str) -> Result<String> {
        ensure!(tenant.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.')), "`tenantId` is not valid");
        let url = format!("{}/{tenant}/oauth2/v2.0/token", self.authority.trim_end_matches('/'));
        let body = Serializer::new(String::new()).extend_pairs(form).append_pair("scope", &format!("{resource}/.default")).finish();
        token(&Http::default(), Request::post(url, body).header("Content-Type", "application/x-www-form-urlencoded")).await
    }

    async fn sign_in_as_service(&self, tenant: &str, client: &str, secret: &str, resource: &str) -> Result<String> {
        self.sign_in(tenant, &[("grant_type", "client_credentials"), ("client_id", client), ("client_secret", secret)], resource).await
    }

    /// The identity of this computer, or of this app in Azure's App Service.
    async fn managed_identity(&self, client: Option<&str>, resource: &str) -> Result<String> {
        let (place, version, header) = match ((self.variable)("IDENTITY_ENDPOINT"), (self.variable)("IDENTITY_HEADER")) {
            (Some(endpoint), Some(secret)) => (endpoint, "2019-08-01", ("X-IDENTITY-HEADER", secret)),
            _ => (self.metadata.clone(), "2018-02-01", ("Metadata", "true".into())),
        };
        let mut url = Url::parse(&place).context("The address of the managed identity is not valid")?;
        url.query_pairs_mut().append_pair("api-version", version).append_pair("resource", resource);
        if let Some(client) = client {
            url.query_pairs_mut().append_pair("client_id", client);
        }
        // Only this computer can ask, a proxy cannot.
        let direct = RequestOptions { no_proxy: url.host_str().map(|host| vec![host.to_string()]), ..RequestOptions::default() };
        token(&Http::new(Some(direct)), Request::get(url).header(header.0, header.1)).await
    }

    async fn whoever_is_there(&self, client: Option<&str>, resource: &str) -> Result<String> {
        let variable = self.variable;
        if let (Some(tenant), Some(id)) = (variable("AZURE_TENANT_ID"), variable("AZURE_CLIENT_ID")) {
            if let Some(secret) = variable("AZURE_CLIENT_SECRET") {
                return self.sign_in_as_service(&tenant, &id, &secret, resource).await;
            }
            if let (Some(user), Some(password)) = (variable("AZURE_USERNAME"), variable("AZURE_PASSWORD")) {
                let form = [("grant_type", "password"), ("client_id", &id), ("username", &user), ("password", &password)];
                return self.sign_in(&tenant, &form, resource).await;
            }
        }
        if let Ok(Ok(token)) = timeout(METADATA_LIMIT, self.managed_identity(client, resource)).await {
            return Ok(token);
        }
        let scope = format!("{resource}/.default");
        let programs: [(&str, &[&str], &str); 2] = [
            ("az", &["account", "get-access-token", "--output", "json", "--resource", resource], "/accessToken"),
            ("azd", &["auth", "token", "--output", "json", "--no-prompt", "--scope", &scope], "/token"),
        ];
        let mut reasons = Vec::new();
        for (program, arguments, place) in programs {
            match from_program(program, arguments, place).await {
                Ok(token) => return Ok(token),
                Err(error) => reasons.push(format!("{program}: {error}")),
            }
        }
        bail!("nobody is signed in. Sign in with `az login`, or set AZURE_TENANT_ID, AZURE_CLIENT_ID and AZURE_CLIENT_SECRET ({})", reasons.join("; "))
    }
}

/// The token in the answer to `request`, or what Entra says is wrong.
async fn token(http: &Http, request: Request) -> Result<String> {
    let response = http.send(request, &CancellationToken::new()).await?;
    let status = response.status();
    let answer: Value = serde_json::from_str(&response.text().await?).with_context(|| format!("The answer is no JSON ({status})"))?;
    match (&answer["access_token"], &answer["error_description"]) {
        (Value::String(token), _) if status.is_success() => Ok(token.clone()),
        (_, Value::String(reason)) => Err(anyhow!("{reason}")),
        _ => Err(anyhow!("{status}")),
    }
}

async fn from_program(program: &str, arguments: &[&str], place: &str) -> Result<String> {
    let mut command = Command::new(find_program(program).context("not installed")?);
    command.args(arguments);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let output = output(command).await?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        bail!("{}", js::truncate(reason.trim(), 300));
    }
    let answer: Value = serde_json::from_slice(&output.stdout).map_err(|_| anyhow!("its answer is no JSON"))?;
    answer.pointer(place).and_then(Value::as_str).map(str::to_string).context("its answer has no token")
}
