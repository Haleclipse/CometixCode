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
