#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CachedQuotaSummary {
    pub(super) state: String,
    pub(super) five_remaining: i64,
    pub(super) seven_remaining: i64,
    pub(super) five_reset_at: Option<String>,
    pub(super) seven_reset_at: Option<String>,
    pub(super) evidence_level: String,
    pub(super) verified_at: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CachedQuotaMatchKind {
    RecordKey,
    IdentityLane,
    SourceAccount,
    EmailLane,
    EmailOnly,
}

pub(super) fn evidence_rank(level: &str) -> i32 {
    match level {
        "app_server_live" => 0,
        "live_verified" => 1,
        "fallback_verified" => 2,
        "weak_cached" => 3,
        "saved_only" => 4,
        "probe_error" => 5,
        _ => 6,
    }
}

pub(super) fn evidence_tag(level: &str) -> Option<&'static str> {
    match level {
        "fallback_verified" => Some("fb"),
        "weak_cached" => Some("weak"),
        _ => None,
    }
}

pub(super) fn match_kind_is_verified(kind: CachedQuotaMatchKind) -> bool {
    matches!(
        kind,
        CachedQuotaMatchKind::RecordKey
            | CachedQuotaMatchKind::IdentityLane
            | CachedQuotaMatchKind::EmailLane
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evidence_rank_is_ordered() {
        assert!(evidence_rank("app_server_live") < evidence_rank("live_verified"));
        assert!(evidence_rank("live_verified") < evidence_rank("fallback_verified"));
        assert!(evidence_rank("fallback_verified") < evidence_rank("weak_cached"));
        assert!(evidence_rank("weak_cached") < evidence_rank("saved_only"));
        assert!(evidence_rank("saved_only") < evidence_rank("probe_error"));
        assert_eq!(evidence_rank("unknown"), 6);
    }

    #[test]
    fn evidence_tag_marks_fallback_and_weak() {
        assert_eq!(evidence_tag("fallback_verified"), Some("fb"));
        assert_eq!(evidence_tag("weak_cached"), Some("weak"));
        assert_eq!(evidence_tag("live_verified"), None);
    }

    #[test]
    fn match_kind_verified_excludes_source_account_and_email_only() {
        assert!(match_kind_is_verified(CachedQuotaMatchKind::RecordKey));
        assert!(match_kind_is_verified(CachedQuotaMatchKind::IdentityLane));
        assert!(match_kind_is_verified(CachedQuotaMatchKind::EmailLane));
        assert!(!match_kind_is_verified(CachedQuotaMatchKind::SourceAccount));
        assert!(!match_kind_is_verified(CachedQuotaMatchKind::EmailOnly));
    }
}
