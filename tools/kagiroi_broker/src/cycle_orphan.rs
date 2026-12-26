//! The broker context a wrapped command receives, and the canonical
//! DevelopmentCycle root.

/// The canonical DevelopmentCycle root.
pub const ROOT: &str = "out/reactor/development-cycle-v1";

/// The broker context every wrapped command receives (`KAGIROI_BUILD_BROKER_*`).
pub fn child_environment(
    class: &str,
    action: &str,
    owner_episode_digest: &str,
    request_started_mono_ms: u64,
    semantic_env_digest: &str,
    source_generation: &str,
) -> [(&'static str, String); 6] {
    [
        ("KAGIROI_BUILD_BROKER_EXECUTION_CLASS", class.to_string()),
        ("KAGIROI_BUILD_BROKER_ACTION_ID", format!("sha256:{action}")),
        (
            "KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST",
            owner_episode_digest.to_string(),
        ),
        (
            "KAGIROI_BUILD_BROKER_REQUEST_STARTED_MONOTONIC_MS",
            request_started_mono_ms.to_string(),
        ),
        (
            "KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST",
            semantic_env_digest.to_string(),
        ),
        (
            "KAGIROI_BUILD_BROKER_SOURCE_GENERATION",
            format!("sha256:{source_generation}"),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_child_receives_the_broker_context() {
        let environment = child_environment(
            "authority-free-local-diagnostic",
            &"a".repeat(64),
            "sha256:e",
            7,
            "sha256:s",
            &"c".repeat(64),
        );
        let names: Vec<_> = environment.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            [
                "KAGIROI_BUILD_BROKER_EXECUTION_CLASS",
                "KAGIROI_BUILD_BROKER_ACTION_ID",
                "KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST",
                "KAGIROI_BUILD_BROKER_REQUEST_STARTED_MONOTONIC_MS",
                "KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST",
                "KAGIROI_BUILD_BROKER_SOURCE_GENERATION",
            ]
        );
        assert_eq!(environment[1].1, format!("sha256:{}", "a".repeat(64)));
        assert_eq!(environment[5].1, format!("sha256:{}", "c".repeat(64)));
    }
}
