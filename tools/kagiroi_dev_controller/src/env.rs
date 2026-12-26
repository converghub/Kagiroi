#[path = "../../../xtask/src/env/workspace_context.rs"]
pub(crate) mod workspace_context;
pub(crate) use workspace_context::declared_boundary_root;
pub(crate) mod env_utils {
    /// The entry resolution of the source context (#239 K3-2b); the first
    /// statement of `run`, which stops on a refusal before any command.
    pub fn resolve_source_context_at_entry() -> anyhow::Result<()> {
        super::workspace_context::resolve_at_entry()
            .map_err(|error| anyhow::anyhow!("CONTROLLER_SOURCE_CONTEXT_REFUSED: {error}"))
    }
    pub fn controller_context() -> anyhow::Result<
        &'static autogenesis_core::source_context::SourceContext<
            autogenesis_core::source_context::ControllerCheckout,
        >,
    > {
        super::workspace_context::context().map_err(|e| anyhow::anyhow!(e))
    }
    pub fn try_workspace_root() -> anyhow::Result<std::path::PathBuf> {
        super::workspace_context::current()
            .map(std::path::Path::to_path_buf)
            .map_err(|e| anyhow::anyhow!(e))
    }
    pub fn workspace_root() -> std::path::PathBuf {
        try_workspace_root().expect("runtime workspace context unavailable")
    }
    /// The diagnostic summary of the resolved source context (#239 K3-1).
    pub fn source_context_summary() -> anyhow::Result<serde_json::Value> {
        super::workspace_context::context()
            .map(|context| context.summary())
            .map_err(|e| anyhow::anyhow!(e))
    }
}
#[path = "../../../xtask/src/env/mutation.rs"]
pub(crate) mod mutation;

pub(crate) mod build_env {
    use std::sync::OnceLock;
    const EXECUTION_INPUT_CONTRACT_JSON: &str =
        include_str!("../../../xtask/support/execution-input-contract-v1.json");

    fn execution_input_contract() -> &'static serde_json::Value {
        static CONTRACT: OnceLock<serde_json::Value> = OnceLock::new();
        CONTRACT.get_or_init(|| {
            let value: serde_json::Value = serde_json::from_str(EXECUTION_INPUT_CONTRACT_JSON)
                .expect("parse tracked execution input contract");
            assert_eq!(
                value.get("schema").and_then(serde_json::Value::as_str),
                Some("kagiroi.execution_input_contract.v1"),
                "execution input contract schema"
            );
            value
        })
    }

    fn execution_input_contract_contains(class: &str, key: &str) -> bool {
        execution_input_contract()
            .get(class)
            .and_then(serde_json::Value::as_array)
            .is_some_and(|keys| keys.iter().any(|candidate| candidate.as_str() == Some(key)))
    }

    pub(crate) fn is_runtime_or_secret_build_env(key: &str) -> bool {
        let secret = key.split('_').any(|segment| {
            matches!(
                segment,
                "TOKEN" | "CREDENTIAL" | "CREDENTIALS" | "SECRET" | "PASSWORD"
            )
        });
        secret || execution_input_contract_contains("runtime_resource", key)
    }
}
