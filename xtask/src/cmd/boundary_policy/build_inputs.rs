//! Portable data from already validated, host-owned captures. Native custody
//! is checked before export; the VM does not replay host inode/PID claims.
//! Import is only an input to the same semantic checker, never authority to
//! run it or to publish a contained verdict. The fixed producer/controller
//! must independently bind these bytes, the source tree, and the worker.
use super::*;

const SCHEMA: &str = "kagiroi.boundary_policy.build_inputs.v1";
const MAX_BYTES: usize = 32 << 20;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CargoCapture {
    payload: Vec<u8>,
    binding: KernelCargoBrokerBindingV2,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoundaryPolicyBuildInputsV1 {
    schema: String,
    role: String,
    source_root: PathBuf,
    source_generation: String,
    cargo_version: Vec<u8>,
    rustc_version: Vec<u8>,
    kernel: CargoCapture,
    acceptance_eligible: bool,
    release_proof: bool,
    direct_merge: bool,
}

impl CargoCapture {
    fn from_native(binding: KernelCargoBrokerBindingV2) -> Result<Self> {
        let payload = stable_protected_regular_v2(
            &binding.immutable_payload_path,
            "portable Cargo capture input",
            true,
        )
        .map_err(anyhow::Error::msg)?;
        Ok(Self { payload, binding })
    }

    fn validate(&self, root: &Path, source: &str) -> Result<()> {
        if self.binding.source_generation != source
            || self.binding.acceptance_eligible
            || self.binding.release_proof
            || self.binding.immutable_payload_digest
                != format!("sha256:{}", sha256_bytes(&self.payload))
            || self.binding.immutable_payload_byte_len != self.payload.len() as u64
            || !self
                .binding
                .immutable_payload_path
                .starts_with(root.join("out/run/build-broker/owner-artifacts-v2"))
            || lexical_normalize_path(&self.binding.immutable_payload_path)
                != self.binding.immutable_payload_path
        {
            bail!("portable Cargo capture source/payload/proof binding mismatch");
        }
        for (value, label) in [
            (&self.binding.broker_log_artifact_digest, "broker log"),
            (
                &self.binding.broker_terminal_artifact_digest,
                "broker terminal",
            ),
            (&self.binding.action_identity, "action"),
            (&self.binding.invocation_identity, "invocation"),
            (&self.binding.worktree_identity, "worktree"),
        ] {
            validate_canonical_sha256_v2(value, label).map_err(anyhow::Error::msg)?;
        }
        Ok(())
    }
}

impl BoundaryPolicyBuildInputsV1 {
    /// Called only by the fixed native input producer, while the source is
    /// fenced by its broker. Both metadata readers validate their original
    /// native owner/custody/capture chains before any portable data is made.
    pub fn capture_native(root: &Path) -> Result<Self> {
        let native = NativeBoundaryPolicyProbesV1;
        let source = native.source_generation(root)?;
        let kernel = native
            .kernel_metadata(root)?
            .context("kernel metadata capture missing")?;
        let value = Self {
            schema: SCHEMA.into(),
            role: "diagnostic_build_environment_input".into(),
            source_root: root.into(),
            source_generation: source.clone(),
            cargo_version: native.tool_version("cargo", "-V")?,
            rustc_version: native.tool_version("rustc", "-Vv")?,
            kernel: CargoCapture::from_native(
                kernel
                    .broker_binding
                    .context("kernel broker binding missing")?,
            )?,
            acceptance_eligible: false,
            release_proof: false,
            direct_merge: false,
        };
        if native.source_generation(root)? != source {
            bail!("source changed while capturing portable boundary-policy inputs");
        }
        // The producer and the VM use the same bounded wire decoder. This
        // validates the actual serialized size/shape before sealing it and
        // keeps the normal xtask build on the production import contract.
        let bytes = serde_json::to_vec(&value)?;
        Self::from_bound_bytes(
            &bytes,
            &format!("sha256:{}", sha256_bytes(&bytes)),
            root,
            &source,
        )
    }

    /// `expected_digest`, root and source are supplied by the fixed workload's
    /// sealed request. This checks imported data; it does not authenticate the
    /// producer, admit an execution, or reinterpret native custody as VM proof.
    pub fn from_bound_bytes(
        bytes: &[u8],
        expected_digest: &str,
        root: &Path,
        source: &str,
    ) -> Result<Self> {
        if bytes.len() > MAX_BYTES || expected_digest != format!("sha256:{}", sha256_bytes(bytes)) {
            bail!("boundary-policy build input size/digest mismatch");
        }
        let raw = kagiroi_broker::protected_data::unique_json(bytes)
            .context("decode unique boundary-policy build input")?;
        let value: Self = serde_json::from_value(raw)?;
        value.validate(root, source)?;
        Ok(value)
    }

    fn validate(&self, root: &Path, source: &str) -> Result<()> {
        validate_canonical_sha256_v2(source, "portable source").map_err(anyhow::Error::msg)?;
        if self.schema != SCHEMA
            || self.role != "diagnostic_build_environment_input"
            || self.source_root != root
            || !root.is_absolute()
            || lexical_normalize_path(root) != root
            || self.source_generation != source
            || self.acceptance_eligible
            || self.release_proof
            || self.direct_merge
        {
            bail!("boundary-policy build input identity/posture mismatch");
        }
        for bytes in [&self.cargo_version, &self.rustc_version] {
            if bytes.is_empty() || bytes.len() > 4096 || std::str::from_utf8(bytes).is_err() {
                bail!("boundary-policy tool observation malformed");
            }
        }
        self.kernel.validate(root, source)?;
        Ok(())
    }

    fn require_root(&self, root: &Path) -> Result<()> {
        if root != self.source_root {
            bail!("boundary-policy input belongs to another checkout");
        }
        Ok(())
    }
}

impl BoundaryPolicyProbesV1 for BoundaryPolicyBuildInputsV1 {
    fn source_generation(&self, root: &Path) -> Result<String> {
        self.require_root(root)?;
        Ok(self.source_generation.clone())
    }

    fn tool_version(&self, tool: &str, argument: &str) -> Result<Vec<u8>> {
        match (tool, argument) {
            ("cargo", "-V") => Ok(self.cargo_version.clone()),
            ("rustc", "-Vv") => Ok(self.rustc_version.clone()),
            _ => bail!("unsupported portable boundary-policy tool observation"),
        }
    }

    fn kernel_metadata(&self, root: &Path) -> Result<Option<KernelCargoMetadataArtifactV2>> {
        self.require_root(root)?;
        let mut artifact =
            extract_unique_cargo_metadata_from_broker_log_v2(&self.kernel.payload, root)
                .map_err(anyhow::Error::msg)?;
        validate_kernel_reachable_local_codegen_files_v2(root, &artifact.metadata)
            .map_err(anyhow::Error::msg)?;
        artifact.broker_binding = Some(self.kernel.binding.clone());
        Ok(Some(artifact))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> BoundaryPolicyBuildInputsV1 {
        let root = PathBuf::from("/repo/boundary-check");
        let hash = "a".repeat(64);
        let payload = b"{}".to_vec();
        let capture = CargoCapture {
            binding: KernelCargoBrokerBindingV2 {
                broker_log_artifact_digest: hash.clone(),
                broker_terminal_artifact_digest: hash.clone(),
                source_generation: hash.clone(),
                action_identity: hash.clone(),
                invocation_identity: hash.clone(),
                worktree_identity: hash.clone(),
                immutable_payload_path: root
                    .join("out/run/build-broker/owner-artifacts-v2/fixture/payload"),
                immutable_payload_digest: format!("sha256:{}", sha256_bytes(&payload)),
                immutable_payload_byte_len: payload.len() as u64,
                acceptance_eligible: false,
                release_proof: false,
            },
            payload,
        };
        BoundaryPolicyBuildInputsV1 {
            schema: SCHEMA.into(),
            role: "diagnostic_build_environment_input".into(),
            source_root: root,
            source_generation: hash,
            cargo_version: b"cargo fixture".to_vec(),
            rustc_version: b"rustc fixture".to_vec(),
            kernel: capture,
            acceptance_eligible: false,
            release_proof: false,
            direct_merge: false,
        }
    }

    #[test]
    fn portable_inputs_bind_bytes_source_root_and_false_posture_without_granting_authority() {
        let fixture = fixture();
        let bytes = serde_json::to_vec(&fixture).unwrap();
        let digest = format!("sha256:{}", sha256_bytes(&bytes));
        let imported = BoundaryPolicyBuildInputsV1::from_bound_bytes(
            &bytes,
            &digest,
            &fixture.source_root,
            &fixture.source_generation,
        )
        .unwrap();
        assert!(imported.tool_version("cargo", "build").is_err());
        assert!(
            imported
                .source_generation(Path::new("/another/repo"))
                .is_err()
        );
        assert!(
            BoundaryPolicyBuildInputsV1::from_bound_bytes(
                &bytes,
                &format!("sha256:{}", "b".repeat(64)),
                &fixture.source_root,
                &fixture.source_generation
            )
            .is_err()
        );
        assert!(
            BoundaryPolicyBuildInputsV1::from_bound_bytes(
                &bytes,
                &digest,
                &fixture.source_root,
                &"b".repeat(64)
            )
            .is_err()
        );
        // Even a correctly bound fixture is merely data: malformed Cargo
        // metadata must still fail the canonical semantic reader.
        assert!(imported.kernel_metadata(&fixture.source_root).is_err());
        for case in 0..8 {
            let mut bad = fixture.clone();
            match case {
                0 => bad.acceptance_eligible = true,
                1 => bad.kernel.payload.push(0),
                2 => bad.kernel.binding.release_proof = true,
                3 => bad.kernel.binding.immutable_payload_path = PathBuf::from("/outside/payload"),
                4 => bad.kernel.binding.immutable_payload_path.push("../other"),
                5 => bad.source_root = PathBuf::from("/another/repo"),
                6 => bad.kernel.binding.invocation_identity.clear(),
                _ => bad.rustc_version.clear(),
            }
            let bytes = serde_json::to_vec(&bad).unwrap();
            let digest = format!("sha256:{}", sha256_bytes(&bytes));
            assert!(
                BoundaryPolicyBuildInputsV1::from_bound_bytes(
                    &bytes,
                    &digest,
                    &fixture.source_root,
                    &fixture.source_generation
                )
                .is_err(),
                "{case}"
            );
        }
        let mut unknown: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        unknown["authority"] = serde_json::json!(true);
        let bytes = serde_json::to_vec(&unknown).unwrap();
        let digest = format!("sha256:{}", sha256_bytes(&bytes));
        assert!(
            BoundaryPolicyBuildInputsV1::from_bound_bytes(
                &bytes,
                &digest,
                &fixture.source_root,
                &fixture.source_generation
            )
            .is_err()
        );
    }
}
