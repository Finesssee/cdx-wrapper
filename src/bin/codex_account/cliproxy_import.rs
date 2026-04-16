use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct CliproxyCodexExport {
    #[serde(default)]
    pub(super) access_token: String,
    #[serde(default)]
    pub(super) refresh_token: String,
    #[serde(default)]
    pub(super) id_token: String,
    #[serde(default)]
    pub(super) account_id: String,
    #[serde(default)]
    pub(super) auth_mode: String,
    #[serde(default)]
    pub(super) email: String,
    #[serde(default)]
    pub(super) label: String,
    #[serde(default)]
    pub(super) last_refresh: String,
    #[serde(default)]
    pub(super) disabled: bool,
    #[serde(default)]
    pub(super) source: String,
    #[serde(default)]
    pub(super) source_account: String,
    #[serde(default)]
    pub(super) source_path: String,
    #[serde(default)]
    pub(super) identity_key: String,
    #[serde(default)]
    pub(super) lane_key: String,
    #[serde(default)]
    pub(super) lane_source: String,
    #[serde(default)]
    pub(super) lane_last_confirmed_at: String,
    #[serde(default)]
    pub(super) last_known_plan_tier: String,
    #[serde(default)]
    pub(super) last_known_plan_type: String,
    #[serde(default)]
    pub(super) token_plan_hint: String,
    #[serde(default)]
    pub(super) captured_at: String,
    #[serde(default)]
    pub(super) name: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum CliproxyImportDisposition {
    New,
    Managed,
    Conflict,
    Stale,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct CliproxyImportRow {
    pub(super) file: String,
    pub(super) source_account: String,
    pub(super) email: String,
    pub(super) disposition: CliproxyImportDisposition,
    pub(super) existing_account: Option<String>,
    pub(super) imported_account: Option<String>,
    pub(super) reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_disposition_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&CliproxyImportDisposition::New).unwrap(),
            "\"new\""
        );
        assert_eq!(
            serde_json::to_string(&CliproxyImportDisposition::Managed).unwrap(),
            "\"managed\""
        );
        assert_eq!(
            serde_json::to_string(&CliproxyImportDisposition::Conflict).unwrap(),
            "\"conflict\""
        );
        assert_eq!(
            serde_json::to_string(&CliproxyImportDisposition::Stale).unwrap(),
            "\"stale\""
        );
    }

    #[test]
    fn codex_export_tolerates_missing_fields() {
        let parsed: CliproxyCodexExport = serde_json::from_str("{}").unwrap();
        assert_eq!(parsed.access_token, "");
        assert!(!parsed.disabled);
    }

    #[test]
    fn codex_export_reads_expected_fields() {
        let json = r#"{
            "access_token": "tok",
            "email": "a@b.co",
            "disabled": true,
            "identity_key": "id-1",
            "lane_key": "paid",
            "captured_at": "2026-03-01T00:00:00Z"
        }"#;
        let parsed: CliproxyCodexExport = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.access_token, "tok");
        assert_eq!(parsed.email, "a@b.co");
        assert!(parsed.disabled);
        assert_eq!(parsed.identity_key, "id-1");
        assert_eq!(parsed.lane_key, "paid");
    }
}
