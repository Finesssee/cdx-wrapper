#[derive(Clone, Debug, Default)]
pub(super) struct Metadata {
    pub(super) label: String,
    pub(super) email: String,
    pub(super) account_id: String,
    pub(super) auth_source: String,
    pub(super) imported_from: String,
    pub(super) identity_key: String,
    pub(super) workspace_key: String,
    pub(super) workspace_title: String,
    pub(super) lane_key: String,
    pub(super) lane_source: String,
    pub(super) lane_last_confirmed_at: String,
    pub(super) entitlements: Vec<MetadataEntitlement>,
    pub(super) last_known_plan_tier: String,
    pub(super) note: String,
    pub(super) favorite: bool,
    pub(super) last_used_machine: String,
    pub(super) last_used_at: String,
    pub(super) last_known_plan_type: String,
    pub(super) last_plan_seen_at: String,
    pub(super) free_plan_since: String,
    pub(super) route_blocked_reason: String,
}

#[derive(Clone, Debug, Default)]
pub(super) struct MetadataEntitlement {
    pub(super) entitlement_key: String,
    pub(super) lane_key: String,
    pub(super) workspace_key: String,
    pub(super) workspace_title: String,
    pub(super) lane_source: String,
    pub(super) lane_last_confirmed_at: String,
    pub(super) last_known_plan_type: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_default_is_empty() {
        let meta = Metadata::default();
        assert!(meta.label.is_empty());
        assert!(meta.email.is_empty());
        assert!(meta.entitlements.is_empty());
        assert!(!meta.favorite);
    }

    #[test]
    fn metadata_entitlement_default_is_empty() {
        let ent = MetadataEntitlement::default();
        assert!(ent.entitlement_key.is_empty());
        assert!(ent.lane_key.is_empty());
        assert!(ent.last_known_plan_type.is_empty());
    }

    #[test]
    fn metadata_holds_entitlements_by_value() {
        let mut meta = Metadata::default();
        meta.entitlements.push(MetadataEntitlement {
            entitlement_key: "codex-paid".to_string(),
            lane_key: "paid".to_string(),
            ..Default::default()
        });
        assert_eq!(meta.entitlements.len(), 1);
        assert_eq!(meta.entitlements[0].entitlement_key, "codex-paid");
    }
}
