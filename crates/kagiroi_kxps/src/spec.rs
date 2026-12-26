use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

pub const KXPS_VERSION_V1: u32 = 1;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct KxpsSpec {
    pub version: u32,
    pub name: Option<String>,
    #[serde(default)]
    pub principal: Vec<KxpsPrincipal>,
    #[serde(default)]
    pub namespace_acl: Vec<KxpsNamespaceAcl>,
    #[serde(default)]
    pub pool: Vec<KxpsPool>,
    #[serde(default)]
    pub device: Vec<KxpsDevice>,
    #[serde(default)]
    pub channel: Vec<KxpsChannel>,
    #[serde(default)]
    pub influence: Vec<KxpsInfluence>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct KxpsPrincipal {
    pub name: String,
    pub pid: u32,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct KxpsNamespaceAcl {
    pub principal: String,
    pub namespace: String,
    pub op: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct KxpsPool {
    pub name: String,
    #[serde(default)]
    pub units_total: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct KxpsDevice {
    pub name: String,
    #[serde(default)]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct KxpsChannel {
    pub name: String,
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub shm_pages: Option<u32>,
    #[serde(default)]
    pub doorbell_rate: Option<u32>,
    #[serde(default)]
    pub doorbell_burst: Option<u32>,
    #[serde(default)]
    pub flow_control: Option<KxpsChannelFlowControl>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct KxpsChannelFlowControl {
    pub kind: String,
    #[serde(default)]
    pub min_writes_between_signals: Option<u32>,
    #[serde(default)]
    pub max_writes_no_signal: Option<u32>,
    #[serde(default)]
    pub signal_threshold_permille: Option<u16>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct KxpsInfluence {
    pub kind: String,
    pub from: String,
    pub to: String,
}

pub fn parse_spec(text: &str) -> Result<KxpsSpec> {
    toml::from_str(text).context("failed to parse kxps.toml")
}

pub fn read_spec(spec_path: &Path) -> Result<String> {
    fs::read_to_string(spec_path)
        .with_context(|| format!("failed to read spec: {}", spec_path.display()))
}
