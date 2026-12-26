//! Reads a policy that an earlier contract left in the ledger's history.
use super::*;

/// Historical v1/v2 policies remain byte-structurally unchanged in history.
/// The current admission policy never uses this decoder and requires every
/// current field. No old policy is silently treated as the current contract.
pub(crate) mod historical_policy {
    use super::*;
    pub fn serialize<S: serde::Serializer>(
        policy: &Policy,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut value = serde_json::to_value(policy).map_err(serde::ser::Error::custom)?;
        if policy.contract == "kagiroi.host_ram.policy.v1" {
            value.as_object_mut().unwrap().remove("feedback");
        }
        if matches!(
            policy.contract.as_str(),
            "kagiroi.host_ram.policy.v1" | "kagiroi.host_ram.policy.v2"
        ) {
            value.as_object_mut().unwrap().remove("max_root_grants");
        }
        value.serialize(serializer)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Policy, D::Error> {
        let mut value = Value::deserialize(deserializer)?;
        if value["contract"] == "kagiroi.host_ram.policy.v1" {
            if value.get("feedback").is_some() {
                return Err(serde::de::Error::custom("v1 policy has v2 feedback"));
            }
            value["feedback"] = json!(managed::FeedbackPolicy::disabled());
        }
        if matches!(
            value["contract"].as_str(),
            Some("kagiroi.host_ram.policy.v1" | "kagiroi.host_ram.policy.v2")
        ) {
            if value.get("max_root_grants").is_some() {
                return Err(serde::de::Error::custom(
                    "old policy has current root limit",
                ));
            }
            value["max_root_grants"] = json!(DEFAULT_MAX_ROOT_GRANTS);
        } else if value["contract"] != POLICY_CONTRACT {
            return Err(serde::de::Error::custom(
                "unknown historical policy contract",
            ));
        }
        serde_json::from_value(value).map_err(serde::de::Error::custom)
    }
}
