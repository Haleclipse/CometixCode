//! Maps to: `@modelcontextprotocol/sdk` 1.27.1 `dist/esm/shared/auth.js`, the
//! zod schemas the OAuth client parses responses with.
//!
//! Each schema is a struct that keeps the value it was parsed from (the
//! `looseObject`s keep unknown keys, the `z.object`s strip them) and
//! the fields the client reads. `parse` checks what the schema checks: the
//! required fields, every listed field's type, and the URL fields — `z.url()`
//! is a URL that parses, `SafeUrlSchema` one that is also not `javascript:`,
//! `data:` or `vbscript:` — and keeps a URL field as zod outputs it, its
//! href. zod's own error text is not reproduced; the message names the
//! field. Not reproduced either: a `z.object`'s output keeps only its own
//! keys, in its order (here the OIDC metadata keeps its own keys in the
//! response's order, and the client information keeps them all), and
//! `OptionalSafeUrlSchema` outputs `""` as
//! `undefined` (kept as `""` here).

use serde_json::Value;

/// The checks a field's schema makes.
#[derive(Clone, Copy)]
enum FieldType {
    Text,
    /// `z.string().url()` / `z.url()`.
    Url,
    /// `SafeUrlSchema` (`:5-20`).
    SafeUrl,
    StringArray,
    SafeUrlArray,
    Boolean,
    Number,
    Any,
}

/// `z.url()`'s check and output (zod 3.25.74 `v4/core/schemas.js:155-209`,
/// `$ZodURL`): a value `new URL` takes, written back as its `href` — less
/// the `/` the href ends with when the value did not.
fn zod_url_output(value: &str) -> Option<String> {
    let href = ada_url::Url::parse(value, None).ok()?.href().to_owned();
    Some(match href.strip_suffix('/') {
        Some(trimmed) if !value.ends_with('/') => trimmed.to_owned(),
        _ => href,
    })
}

fn is_url(value: &str) -> bool {
    zod_url_output(value).is_some()
}

/// `SafeUrlSchema`'s refinements see `z.url()`'s output.
fn is_safe_url(value: &str) -> bool {
    zod_url_output(value)
        .and_then(|output| ada_url::Url::parse(&output, None).ok())
        .is_some_and(|url| !matches!(url.protocol(), "javascript:" | "data:" | "vbscript:"))
}

fn field_matches(value: &Value, field_type: FieldType) -> bool {
    match field_type {
        FieldType::Text => value.is_string(),
        FieldType::Url => value.as_str().is_some_and(is_url),
        FieldType::SafeUrl => value.as_str().is_some_and(is_safe_url),
        FieldType::StringArray => value
            .as_array()
            .is_some_and(|items| items.iter().all(Value::is_string)),
        FieldType::SafeUrlArray => value.as_array().is_some_and(|items| {
            items
                .iter()
                .all(|item| item.as_str().is_some_and(is_safe_url))
        }),
        FieldType::Boolean => value.is_boolean(),
        FieldType::Number => value.is_number(),
        FieldType::Any => true,
    }
}

/// An object's fields against `(name, type, required)`: a required field
/// must be there, a present one of the type (`.optional()` takes `undefined`
/// only, so a JSON `null` fails, as in zod).
fn check_fields(
    value: &Value,
    schema: &str,
    fields: &[(&str, FieldType, bool)],
) -> Result<(), String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("{schema}: not an object"))?;
    for (name, field_type, required) in fields {
        match object.get(*name) {
            None if *required => return Err(format!("{schema}: `{name}` is required")),
            None => {}
            Some(field) if !field_matches(field, *field_type) => {
                return Err(format!("{schema}: `{name}` is invalid"));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// A checked object as the schema outputs it: the URL fields' values
/// written back as `z.url()` writes them ([`zod_url_output`]).
fn url_fields_output(value: &Value, fields: &[(&str, FieldType, bool)]) -> Value {
    let mut output = value.clone();
    let Some(object) = output.as_object_mut() else {
        return output;
    };
    let rewrite = |field: &mut Value| {
        if let Some(written) = field.as_str().and_then(zod_url_output) {
            *field = Value::String(written);
        }
    };
    for (name, field_type, _) in fields {
        match (field_type, object.get_mut(*name)) {
            (FieldType::Url | FieldType::SafeUrl, Some(field)) => rewrite(field),
            (FieldType::SafeUrlArray, Some(Value::Array(items))) => {
                items.iter_mut().for_each(rewrite);
            }
            _ => {}
        }
    }
    output
}

fn string_field(value: &Value, name: &str) -> Option<String> {
    value.get(name)?.as_str().map(ToOwned::to_owned)
}

fn string_array_field(value: &Value, name: &str) -> Option<Vec<String>> {
    Some(
        value
            .get(name)?
            .as_array()?
            .iter()
            .filter_map(|item| item.as_str().map(ToOwned::to_owned))
            .collect(),
    )
}

/// Maps to: `OAuthProtectedResourceMetadataSchema` (`:24-39`), RFC 9728.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OAuthProtectedResourceMetadata {
    pub(crate) raw: Value,
    pub(crate) resource: String,
    pub(crate) authorization_servers: Option<Vec<String>>,
    pub(crate) scopes_supported: Option<Vec<String>>,
}

impl OAuthProtectedResourceMetadata {
    pub(crate) fn parse(value: &Value) -> Result<Self, String> {
        use FieldType::*;
        const FIELDS: &[(&str, FieldType, bool)] = &[
            ("resource", Url, true),
            ("authorization_servers", SafeUrlArray, false),
            ("jwks_uri", Url, false),
            ("scopes_supported", StringArray, false),
            ("bearer_methods_supported", StringArray, false),
            ("resource_signing_alg_values_supported", StringArray, false),
            ("resource_name", Text, false),
            ("resource_documentation", Text, false),
            ("resource_policy_uri", Url, false),
            ("resource_tos_uri", Url, false),
            ("tls_client_certificate_bound_access_tokens", Boolean, false),
            ("authorization_details_types_supported", StringArray, false),
            ("dpop_signing_alg_values_supported", StringArray, false),
            ("dpop_bound_access_tokens_required", Boolean, false),
        ];
        check_fields(value, "OAuthProtectedResourceMetadata", FIELDS)?;
        let value = &url_fields_output(value, FIELDS);
        Ok(Self {
            raw: value.clone(),
            resource: string_field(value, "resource").unwrap_or_default(),
            authorization_servers: string_array_field(value, "authorization_servers"),
            scopes_supported: string_array_field(value, "scopes_supported"),
        })
    }
}

/// Maps to: `OAuthMetadataSchema` (`:43-63`, RFC 8414) and
/// `OpenIdProviderDiscoveryMetadataSchema` (`:111-116`), the two shapes an
/// authorization server's metadata is parsed as.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AuthorizationServerMetadata {
    pub(crate) raw: Value,
    pub(crate) issuer: String,
    pub(crate) authorization_endpoint: String,
    pub(crate) token_endpoint: String,
    pub(crate) registration_endpoint: Option<String>,
    pub(crate) scopes_supported: Option<Vec<String>>,
    pub(crate) response_types_supported: Vec<String>,
    pub(crate) token_endpoint_auth_methods_supported: Option<Vec<String>>,
    pub(crate) code_challenge_methods_supported: Option<Vec<String>>,
    pub(crate) client_id_metadata_document_supported: Option<bool>,
    pub(crate) revocation_endpoint: Option<String>,
}

/// `OAuthMetadataSchema`'s fields (`:43-63`).
const OAUTH_METADATA_FIELDS: &[(&str, FieldType, bool)] = {
    use FieldType::*;
    &[
        ("issuer", Text, true),
        ("authorization_endpoint", SafeUrl, true),
        ("token_endpoint", SafeUrl, true),
        ("registration_endpoint", SafeUrl, false),
        ("scopes_supported", StringArray, false),
        ("response_types_supported", StringArray, true),
        ("response_modes_supported", StringArray, false),
        ("grant_types_supported", StringArray, false),
        ("token_endpoint_auth_methods_supported", StringArray, false),
        (
            "token_endpoint_auth_signing_alg_values_supported",
            StringArray,
            false,
        ),
        ("service_documentation", SafeUrl, false),
        ("revocation_endpoint", SafeUrl, false),
        (
            "revocation_endpoint_auth_methods_supported",
            StringArray,
            false,
        ),
        (
            "revocation_endpoint_auth_signing_alg_values_supported",
            StringArray,
            false,
        ),
        ("introspection_endpoint", Text, false),
        (
            "introspection_endpoint_auth_methods_supported",
            StringArray,
            false,
        ),
        (
            "introspection_endpoint_auth_signing_alg_values_supported",
            StringArray,
            false,
        ),
        ("code_challenge_methods_supported", StringArray, false),
        ("client_id_metadata_document_supported", Boolean, false),
    ]
};

/// `OpenIdProviderDiscoveryMetadataSchema`'s fields (`:68-116`): the OIDC
/// provider metadata's (`OpenIdProviderMetadataSchema`) with OAuth's
/// `code_challenge_methods_supported`.
const OPENID_PROVIDER_DISCOVERY_METADATA_FIELDS: &[(&str, FieldType, bool)] = {
    use FieldType::*;
    &[
        ("issuer", Text, true),
        ("authorization_endpoint", SafeUrl, true),
        ("token_endpoint", SafeUrl, true),
        ("userinfo_endpoint", SafeUrl, false),
        ("jwks_uri", SafeUrl, true),
        ("registration_endpoint", SafeUrl, false),
        ("scopes_supported", StringArray, false),
        ("response_types_supported", StringArray, true),
        ("response_modes_supported", StringArray, false),
        ("grant_types_supported", StringArray, false),
        ("acr_values_supported", StringArray, false),
        ("subject_types_supported", StringArray, true),
        ("id_token_signing_alg_values_supported", StringArray, true),
        (
            "id_token_encryption_alg_values_supported",
            StringArray,
            false,
        ),
        (
            "id_token_encryption_enc_values_supported",
            StringArray,
            false,
        ),
        ("userinfo_signing_alg_values_supported", StringArray, false),
        (
            "userinfo_encryption_alg_values_supported",
            StringArray,
            false,
        ),
        (
            "userinfo_encryption_enc_values_supported",
            StringArray,
            false,
        ),
        (
            "request_object_signing_alg_values_supported",
            StringArray,
            false,
        ),
        (
            "request_object_encryption_alg_values_supported",
            StringArray,
            false,
        ),
        (
            "request_object_encryption_enc_values_supported",
            StringArray,
            false,
        ),
        ("token_endpoint_auth_methods_supported", StringArray, false),
        (
            "token_endpoint_auth_signing_alg_values_supported",
            StringArray,
            false,
        ),
        ("display_values_supported", StringArray, false),
        ("claim_types_supported", StringArray, false),
        ("claims_supported", StringArray, false),
        ("service_documentation", Text, false),
        ("claims_locales_supported", StringArray, false),
        ("ui_locales_supported", StringArray, false),
        ("claims_parameter_supported", Boolean, false),
        ("request_parameter_supported", Boolean, false),
        ("request_uri_parameter_supported", Boolean, false),
        ("require_request_uri_registration", Boolean, false),
        ("op_policy_uri", SafeUrl, false),
        ("op_tos_uri", SafeUrl, false),
        ("client_id_metadata_document_supported", Boolean, false),
        ("code_challenge_methods_supported", StringArray, false),
    ]
};

impl AuthorizationServerMetadata {
    fn from_checked(value: &Value) -> Self {
        Self {
            raw: value.clone(),
            issuer: string_field(value, "issuer").unwrap_or_default(),
            authorization_endpoint: string_field(value, "authorization_endpoint")
                .unwrap_or_default(),
            token_endpoint: string_field(value, "token_endpoint").unwrap_or_default(),
            registration_endpoint: string_field(value, "registration_endpoint"),
            scopes_supported: string_array_field(value, "scopes_supported"),
            response_types_supported: string_array_field(value, "response_types_supported")
                .unwrap_or_default(),
            token_endpoint_auth_methods_supported: string_array_field(
                value,
                "token_endpoint_auth_methods_supported",
            ),
            code_challenge_methods_supported: string_array_field(
                value,
                "code_challenge_methods_supported",
            ),
            client_id_metadata_document_supported: value
                .get("client_id_metadata_document_supported")
                .and_then(Value::as_bool),
            revocation_endpoint: string_field(value, "revocation_endpoint"),
        }
    }

    /// `OAuthMetadataSchema.parse` (`:43-63`).
    pub(crate) fn parse_oauth(value: &Value) -> Result<Self, String> {
        check_fields(value, "OAuthMetadata", OAUTH_METADATA_FIELDS)?;
        Ok(Self::from_checked(&url_fields_output(
            value,
            OAUTH_METADATA_FIELDS,
        )))
    }

    /// `OpenIdProviderDiscoveryMetadataSchema.parse` (`:68-116`): the OIDC
    /// provider metadata's fields (`OpenIdProviderMetadataSchema`) with
    /// OAuth's `code_challenge_methods_supported`. It is a `z.object`, not a
    /// `looseObject`, so the keys it does not list are stripped — a
    /// nonstandard `scope` among them.
    pub(crate) fn parse_openid(value: &Value) -> Result<Self, String> {
        const FIELDS: &[(&str, FieldType, bool)] = OPENID_PROVIDER_DISCOVERY_METADATA_FIELDS;
        check_fields(value, "OpenIdProviderDiscoveryMetadata", FIELDS)?;
        let stripped = url_fields_output(value, FIELDS)
            .as_object()
            .map(|object| {
                object
                    .iter()
                    .filter(|(key, _)| FIELDS.iter().any(|(name, _, _)| name == key))
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect::<serde_json::Map<_, _>>()
            })
            .unwrap_or_default();
        Ok(Self::from_checked(&Value::Object(stripped)))
    }

    /// A cached value (`cachedState.authorizationServerMetadata`), which the
    /// SDK uses as it is (no URL written back), read as OAuth metadata.
    /// Deviation: a cached value missing what the client reads is no
    /// metadata here, where JS would read `undefined` out of it.
    pub(crate) fn from_cached(value: &Value) -> Option<Self> {
        check_fields(value, "OAuthMetadata", OAUTH_METADATA_FIELDS)
            .or_else(|_| {
                check_fields(
                    value,
                    "OpenIdProviderDiscoveryMetadata",
                    OPENID_PROVIDER_DISCOVERY_METADATA_FIELDS,
                )
            })
            .ok()?;
        Some(Self::from_checked(value))
    }
}

/// Maps to: `OAuthTokensSchema` (`:120-129`), `.strip()`ed to its fields.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OAuthTokens {
    pub(crate) access_token: String,
    pub(crate) id_token: Option<String>,
    pub(crate) token_type: String,
    pub(crate) expires_in: Option<f64>,
    pub(crate) scope: Option<String>,
    pub(crate) refresh_token: Option<String>,
}

impl OAuthTokens {
    /// `OAuthTokensSchema.parse`: `access_token` and `token_type` strings,
    /// `expires_in` coerced to a number (`z.coerce.number()`, which fails NaN
    /// and the infinities), the others strings when present. A refusal names
    /// the field, as zod's issues do, and never carries the value (a
    /// response that fails here still holds tokens).
    pub(crate) fn parse(value: &Value) -> Result<Self, String> {
        const SCHEMA: &str = "OAuthTokens";
        let object = value
            .as_object()
            .ok_or_else(|| format!("{SCHEMA}: not an object"))?;
        let invalid = |key: &str| format!("{SCHEMA}: `{key}` is invalid");
        let string = |key: &str| match object.get(key) {
            None => Err(format!("{SCHEMA}: `{key}` is required")),
            Some(Value::String(text)) => Ok(text.clone()),
            Some(_) => Err(invalid(key)),
        };
        let optional_string = |key: &str| match object.get(key) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(_) => Err(invalid(key)),
        };
        // In the schema's order, so the first failing field is zod's first
        // issue.
        let access_token = string("access_token")?;
        let id_token = optional_string("id_token")?;
        let token_type = string("token_type")?;
        let expires_in = match object.get("expires_in") {
            None => None,
            Some(value) => {
                let number = crate::utils::zod::js_to_number(value);
                if !number.is_finite() {
                    return Err(invalid("expires_in"));
                }
                Some(number)
            }
        };
        Ok(Self {
            access_token,
            id_token,
            token_type,
            expires_in,
            scope: optional_string("scope")?,
            refresh_token: optional_string("refresh_token")?,
        })
    }
}

/// Maps to: `OAuthErrorResponseSchema` (`:133-137`): the `error` string, with
/// the description when it is one.
pub(crate) fn oauth_error_response(value: &Value) -> Option<(String, Option<String>)> {
    let object = value.as_object()?;
    let error = object.get("error")?.as_str()?.to_string();
    let description = match object.get("error_description") {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return None,
    };
    match object.get("error_uri") {
        None | Some(Value::String(_)) => Some((error, description)),
        Some(_) => None,
    }
}

/// Maps to: `OAuthClientMetadataSchema` (`:145-165`), what a client sends to
/// dynamic registration — as CC's provider builds it (`clientMetadata`,
/// `services/mcp/auth.ts:1415-1433`), its keys in that order.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OAuthClientMetadata {
    pub(crate) client_name: String,
    pub(crate) redirect_uris: Vec<String>,
    pub(crate) grant_types: Vec<String>,
    pub(crate) response_types: Vec<String>,
    pub(crate) token_endpoint_auth_method: String,
    pub(crate) scope: Option<String>,
}

impl OAuthClientMetadata {
    /// `JSON.stringify(clientMetadata)`.
    pub(crate) fn to_json(&self) -> Value {
        let mut value = serde_json::json!({
            "client_name": self.client_name,
            "redirect_uris": self.redirect_uris,
            "grant_types": self.grant_types,
            "response_types": self.response_types,
            "token_endpoint_auth_method": self.token_endpoint_auth_method,
        });
        if let Some(scope) = &self.scope {
            value["scope"] = Value::String(scope.clone());
        }
        value
    }
}

/// Maps to: `OAuthClientInformationSchema` (`:168-175`) — the client the
/// provider stores and gives back.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OAuthClientInformation {
    pub(crate) client_id: String,
    pub(crate) client_secret: Option<String>,
}

/// Maps to: `OAuthClientInformationFullSchema` (`:179`), a registration's
/// response: the client metadata's fields and the client's.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OAuthClientInformationFull {
    pub(crate) raw: Value,
    pub(crate) client: OAuthClientInformation,
}

impl OAuthClientInformationFull {
    pub(crate) fn parse(value: &Value) -> Result<Self, String> {
        use FieldType::*;
        const FIELDS: &[(&str, FieldType, bool)] = &[
            ("redirect_uris", SafeUrlArray, true),
            ("token_endpoint_auth_method", Text, false),
            ("grant_types", StringArray, false),
            ("response_types", StringArray, false),
            ("client_name", Text, false),
            ("client_uri", SafeUrl, false),
            ("scope", Text, false),
            ("contacts", StringArray, false),
            ("policy_uri", Text, false),
            ("jwks_uri", SafeUrl, false),
            ("jwks", Any, false),
            ("software_id", Text, false),
            ("software_version", Text, false),
            ("software_statement", Text, false),
            ("client_id", Text, true),
            ("client_secret", Text, false),
            ("client_id_issued_at", Number, false),
            ("client_secret_expires_at", Number, false),
        ];
        check_fields(value, "OAuthClientInformationFull", FIELDS)?;
        // `logo_uri` / `tos_uri` (`OptionalSafeUrlSchema`) also take "".
        const OPTIONAL_SAFE_URL_FIELDS: &[(&str, FieldType, bool)] =
            &[("logo_uri", SafeUrl, false), ("tos_uri", SafeUrl, false)];
        for (key, _, _) in OPTIONAL_SAFE_URL_FIELDS {
            if let Some(field) = value.get(*key)
                && field.as_str() != Some("")
                && !field_matches(field, SafeUrl)
            {
                return Err(format!("OAuthClientInformationFull: `{key}` is invalid"));
            }
        }
        let value = &url_fields_output(&url_fields_output(value, FIELDS), OPTIONAL_SAFE_URL_FIELDS);
        Ok(Self {
            raw: value.clone(),
            client: OAuthClientInformation {
                client_id: string_field(value, "client_id").unwrap_or_default(),
                client_secret: string_field(value, "client_secret"),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn oauth_metadata_needs_its_endpoints_and_response_types() {
        let metadata = json!({
            "issuer": "https://as.example",
            "authorization_endpoint": "https://as.example/authorize",
            "token_endpoint": "https://as.example/token",
            "response_types_supported": ["code"],
            "custom": 1,
        });
        let parsed = AuthorizationServerMetadata::parse_oauth(&metadata).unwrap();
        assert_eq!(parsed.token_endpoint, "https://as.example/token");
        assert_eq!(parsed.raw["custom"], 1);
        let mut missing = metadata.clone();
        missing
            .as_object_mut()
            .unwrap()
            .remove("response_types_supported");
        assert!(AuthorizationServerMetadata::parse_oauth(&missing).is_err());
        let mut unsafe_url = metadata.clone();
        unsafe_url["token_endpoint"] = json!("javascript:alert(1)");
        assert!(AuthorizationServerMetadata::parse_oauth(&unsafe_url).is_err());
        let mut null_optional = metadata;
        null_optional["registration_endpoint"] = Value::Null;
        assert!(AuthorizationServerMetadata::parse_oauth(&null_optional).is_err());
    }

    #[test]
    fn openid_metadata_needs_its_own_required_fields() {
        let metadata = json!({
            "issuer": "https://idp.example",
            "authorization_endpoint": "https://idp.example/authorize",
            "token_endpoint": "https://idp.example/token",
            "jwks_uri": "https://idp.example/jwks",
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["RS256"],
        });
        assert!(AuthorizationServerMetadata::parse_openid(&metadata).is_ok());
        let mut missing = metadata.clone();
        missing.as_object_mut().unwrap().remove("jwks_uri");
        assert!(AuthorizationServerMetadata::parse_openid(&missing).is_err());
        // Its optional fields are typed too.
        let mut claims = metadata.clone();
        claims["claims_supported"] = json!("x");
        assert!(AuthorizationServerMetadata::parse_openid(&claims).is_err());
        // A `z.object`: keys it does not list go, OAuth's looseObject keeps them.
        let mut extra = metadata;
        extra["scope"] = json!("openid profile");
        extra["revocation_endpoint"] = json!("https://idp.example/revoke");
        let parsed = AuthorizationServerMetadata::parse_openid(&extra).unwrap();
        assert_eq!(parsed.raw.get("scope"), None);
        assert_eq!(parsed.revocation_endpoint, None);
        assert_eq!(parsed.raw["jwks_uri"], "https://idp.example/jwks");
        let oauth = AuthorizationServerMetadata::parse_oauth(&json!({
            "issuer": "https://as.example",
            "authorization_endpoint": "https://as.example/authorize",
            "token_endpoint": "https://as.example/token",
            "response_types_supported": ["code"],
            "scope": "read",
        }))
        .unwrap();
        assert_eq!(oauth.raw["scope"], "read");
    }

    #[test]
    fn protected_resource_metadata_needs_a_resource_url() {
        let parsed = OAuthProtectedResourceMetadata::parse(&json!({
            "resource": "https://mcp.example/mcp",
            "authorization_servers": ["https://as.example"],
        }))
        .unwrap();
        assert_eq!(
            parsed.authorization_servers.as_deref(),
            Some(&["https://as.example".to_string()][..])
        );
        assert!(OAuthProtectedResourceMetadata::parse(&json!({"resource": "not a url"})).is_err());
    }

    #[test]
    fn tokens_coerce_the_lifetime_and_need_a_type() {
        let tokens = OAuthTokens::parse(
            &json!({"access_token": "a", "token_type": "Bearer", "expires_in": "3600"}),
        )
        .unwrap();
        assert_eq!(tokens.expires_in, Some(3600.0));
        assert_eq!(
            OAuthTokens::parse(&json!({"access_token": "a"})).unwrap_err(),
            "OAuthTokens: `token_type` is required"
        );
        assert_eq!(
            OAuthTokens::parse(
                &json!({"access_token": "a", "token_type": "Bearer", "expires_in": "soon"})
            )
            .unwrap_err(),
            "OAuthTokens: `expires_in` is invalid"
        );
        // `z.number()` fails the infinities as well.
        assert!(
            OAuthTokens::parse(
                &json!({"access_token": "a", "token_type": "Bearer", "expires_in": "Infinity"})
            )
            .is_err()
        );
        // The refusal never carries a value: the response holds tokens.
        assert_eq!(
            OAuthTokens::parse(&json!({"access_token": "secret", "id_token": null})).unwrap_err(),
            "OAuthTokens: `id_token` is invalid"
        );
    }

    /// `z.url()` writes a URL back as its href, less the `/` the href adds
    /// (zod 3.25.74, Node 24 values from a probe), in every schema's URL
    /// fields; a cached value is used as it is.
    #[test]
    fn url_fields_are_written_back_as_zod_writes_them() {
        for (value, output) in [
            (
                "HTTP://IDP.Example.com:80/token",
                "http://idp.example.com/token",
            ),
            ("https://as.example", "https://as.example"),
            ("https://as.example/", "https://as.example/"),
            ("https://a.example/b/../c", "https://a.example/c"),
            ("https://A.example:443", "https://a.example"),
            ("https://a.example/x?", "https://a.example/x?"),
            (
                "https://a.example/%7e?q=a b",
                "https://a.example/%7e?q=a%20b",
            ),
            ("https://a.example//", "https://a.example//"),
            ("https://Ü.example/p", "https://xn--tda.example/p"),
            ("a:b", "a:b"),
        ] {
            assert_eq!(zod_url_output(value).as_deref(), Some(output), "{value}");
        }

        let metadata = json!({
            "issuer": "https://AS.example",
            "authorization_endpoint": "HTTPS://AS.example:443/authorize",
            "token_endpoint": "https://as.example/a/../token",
            "response_types_supported": ["code"],
        });
        let parsed = AuthorizationServerMetadata::parse_oauth(&metadata).unwrap();
        assert_eq!(parsed.issuer, "https://AS.example");
        assert_eq!(
            parsed.authorization_endpoint,
            "https://as.example/authorize"
        );
        assert_eq!(parsed.token_endpoint, "https://as.example/token");
        assert_eq!(parsed.raw["token_endpoint"], "https://as.example/token");
        assert_eq!(
            AuthorizationServerMetadata::from_cached(&metadata)
                .unwrap()
                .token_endpoint,
            "https://as.example/a/../token"
        );

        let resource = OAuthProtectedResourceMetadata::parse(&json!({
            "resource": "HTTPS://MCP.example/mcp",
            "authorization_servers": ["https://AS.example:443"],
        }))
        .unwrap();
        assert_eq!(resource.resource, "https://mcp.example/mcp");
        assert_eq!(
            resource.authorization_servers.as_deref(),
            Some(&["https://as.example".to_string()][..])
        );

        let client = OAuthClientInformationFull::parse(&json!({
            "client_id": "id",
            "redirect_uris": ["HTTP://LOCALHOST:80/callback"],
            "logo_uri": "https://Logo.example",
        }))
        .unwrap();
        assert_eq!(
            client.raw["redirect_uris"],
            json!(["http://localhost/callback"])
        );
        assert_eq!(client.raw["logo_uri"], "https://logo.example");
    }

    #[test]
    fn registration_responses_need_a_client_id_and_redirect_uris() {
        let parsed = OAuthClientInformationFull::parse(&json!({
            "client_id": "id",
            "client_secret": "secret",
            "redirect_uris": ["http://localhost:1234/callback"],
            "logo_uri": "",
        }))
        .unwrap();
        assert_eq!(parsed.client.client_secret.as_deref(), Some("secret"));
        assert!(
            OAuthClientInformationFull::parse(&json!({"redirect_uris": ["http://localhost/cb"]}))
                .is_err()
        );
    }
}
