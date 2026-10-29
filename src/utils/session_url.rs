//! Maps to: CC `utils/sessionUrl.ts`.

/// Maps to: CC `utils/sessionUrl.ts:4-10` `ParsedSessionUrl`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedSessionUrl {
    pub session_id: String,
    pub ingress_url: Option<String>,
    pub is_url: bool,
    pub jsonl_file: Option<String>,
    pub is_jsonl_file: bool,
}

/// Maps to: CC `utils/sessionUrl.ts:20-63` `parseSessionIdentifier`: a
/// `.jsonl` path (checked first, since a Windows absolute path parses as a URL
/// with the drive letter as its scheme), a plain UUID, or any URL the WHATWG
/// parser accepts (`new URL`, here ada). A path or a URL gets a fresh random
/// session ID.
pub fn parse_session_identifier(resume_identifier: &str) -> Option<ParsedSessionUrl> {
    if resume_identifier.to_lowercase().ends_with(".jsonl") {
        return Some(ParsedSessionUrl {
            session_id: uuid::Uuid::new_v4().to_string(),
            ingress_url: None,
            is_url: false,
            jsonl_file: Some(resume_identifier.to_string()),
            is_jsonl_file: true,
        });
    }

    if crate::utils::session_storage::validate_uuid(resume_identifier) {
        return Some(ParsedSessionUrl {
            session_id: resume_identifier.to_string(),
            ingress_url: None,
            is_url: false,
            jsonl_file: None,
            is_jsonl_file: false,
        });
    }

    if let Ok(url) = ada_url::Url::parse(resume_identifier, None) {
        return Some(ParsedSessionUrl {
            session_id: uuid::Uuid::new_v4().to_string(),
            ingress_url: Some(url.href().to_string()),
            is_url: true,
            jsonl_file: None,
            is_jsonl_file: false,
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expected values from CC `parseSessionIdentifier` under Node 24 and Bun
    /// (identical; the generated IDs are only checked to be UUIDs).
    #[test]
    fn parse_session_identifier_matches_official() {
        let uuid = "550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(
            parse_session_identifier(uuid),
            Some(ParsedSessionUrl {
                session_id: uuid.to_string(),
                ingress_url: None,
                is_url: false,
                jsonl_file: None,
                is_jsonl_file: false,
            })
        );
        let jsonl = parse_session_identifier("C:\\logs\\Session.JSONL").unwrap();
        assert!(jsonl.is_jsonl_file && !jsonl.is_url);
        assert_eq!(jsonl.jsonl_file.as_deref(), Some("C:\\logs\\Session.JSONL"));
        assert!(crate::utils::session_storage::validate_uuid(
            &jsonl.session_id
        ));

        let url = parse_session_identifier("https://Example.com/v1/session/x?y").unwrap();
        assert!(url.is_url && !url.is_jsonl_file);
        assert_eq!(
            url.ingress_url.as_deref(),
            Some("https://example.com/v1/session/x?y")
        );
        assert!(crate::utils::session_storage::validate_uuid(
            &url.session_id
        ));
        assert_eq!(
            parse_session_identifier("foo:bar").and_then(|parsed| parsed.ingress_url),
            Some("foo:bar".to_string())
        );

        for invalid in [
            "",
            " ",
            "my title",
            "550e8400e29b41d4a716446655440000",
            " 550e8400-e29b-41d4-a716-446655440000",
        ] {
            assert_eq!(parse_session_identifier(invalid), None, "{invalid:?}");
        }
    }
}
