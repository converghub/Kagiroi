//! Reopen completed feature campaigns without trusting a saved pass bit.
//! A link pins three small files. Producer Tasks and signed launchers are
//! loaded again in order, keeping at most one old campaign and its parent.
use super::*;
use std::io::Read;
use std::path::Component;

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Previous {
    root: PathBuf,
    recipe_sha256: String,
    lineage_sha256: String,
    trial_sha256: String,
}

#[derive(Default)]
pub(super) struct Seen {
    challenges: BTreeSet<String>,
    boots: BTreeSet<String>,
    tasks: BTreeSet<String>,
    captures: BTreeSet<String>,
}

impl Seen {
    pub(super) fn register(&mut self, run: &Observation, current: &Value) -> Result<()> {
        let challenge = current["challenge"]
            .as_str()
            .context("LINEAGE_FEATURE_CHALLENGE")?;
        ensure!(
            self.challenges.insert(challenge.to_owned())
                && self.boots.insert(run.boot.clone())
                && self.tasks.insert(run.image.producer_task.clone())
                && self.captures.insert(run.image.capture_sha256.clone()),
            "LINEAGE_FEATURE_REUSED_RUN"
        );
        Ok(())
    }
}

fn pinned(path: &Path, hash: &str, limit: u64) -> Result<Vec<u8>> {
    ensure!(
        path.starts_with("out/review")
            && path.components().all(|c| matches!(c, Component::Normal(_)))
            && path.canonicalize()? == std::env::current_dir()?.join(path)
            && path.is_file(),
        "LINEAGE_RESUME_PATH"
    );
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit && hex::encode(Sha256::digest(&bytes)) == hash,
        "LINEAGE_RESUME_CHANGED"
    );
    Ok(bytes)
}

impl Previous {
    fn recipe(&self) -> Result<Experiment> {
        let raw = pinned(
            &self.root.join("series-lineage.json"),
            &self.recipe_sha256,
            65536,
        )?;
        let recipe: Experiment = serde_json::from_slice(&raw)?;
        ensure!(
            matches!(
                recipe,
                Experiment::Series {
                    case: Case::FeatureEvolution,
                    ..
                }
            ),
            "LINEAGE_RESUME_OBJECTIVE"
        );
        Ok(recipe)
    }

    fn check(&self, previous: Option<&Previous>, runs: &[Observation]) -> Result<()> {
        let trial: Value = serde_json::from_slice(&pinned(
            &self.root.join("trial.json"),
            &self.trial_sha256,
            4 << 20,
        )?)?;
        let lineage: Value = serde_json::from_slice(&pinned(
            &self.root.join("series-lineage/generations.json"),
            &self.lineage_sha256,
            4 << 20,
        )?)?;
        let result = &lineage["feature_evolution"];
        let parent = &runs[runs.len() - 2].image;
        let replay = &runs[runs.len() - 1].image;
        ensure!(
            trial["objective"] == "new-feature"
                && trial["passed"] == true
                && trial["stop_reason"] == "reproduced"
                && trial["evidence_root"] == json!(self.root)
                && trial["requested_builds"] == runs.len()
                && trial["source_generation"] == replay.producer_generation
                && trial["lineage_sha256"] == self.lineage_sha256
                && trial["previous"] == json!(previous)
                && lineage["previous"] == json!(previous)
                && trial["role"] == "diagnostic_fallback"
                && trial["release_proof"] == false
                && trial["acceptance_eligible"] == false
                && trial["direct_merge"] == false
                && lineage["schema"] == "kagiroi.self_host.generations.v1"
                && lineage["approval_or_release_proof"] == false
                && lineage["cold_trials"]
                    .as_array()
                    .is_some_and(|rows| rows.len() == runs.len() - 1)
                && lineage["resume_trial"].is_object() == previous.is_some()
                && lineage["builders"]
                    == json!(runs.iter().map(Observation::report).collect::<Vec<_>>())
                && result["new_capabilities_verified"] == true
                && result["final_raw_reproduced"] == true
                && result["final_elf_reproduced"] == true
                && parent.raw_sha256 == replay.raw_sha256
                && parent.artifacts.kernel_sha256() == replay.artifacts.kernel_sha256(),
            "LINEAGE_RESUME_NOT_REPRODUCED"
        );
        Ok(())
    }
}

pub(super) fn recheck(mut link: Option<Previous>, seen: &mut Seen) -> Result<Option<Observation>> {
    let mut roots = BTreeSet::new();
    let mut links = Vec::new();
    while let Some(current) = link {
        ensure!(roots.insert(current.root.clone()), "LINEAGE_RESUME_CYCLE");
        link = current.recipe()?.previous();
        links.push(current);
    }
    let mut anchor = None;
    for current in links.into_iter().rev() {
        let recipe = current.recipe()?;
        let previous = recipe.previous();
        let (_, inputs) = recipe.into_series()?;
        distinct_inputs(&inputs)?;
        let mut runs = inputs
            .iter()
            .map(Generation::observe)
            .collect::<Result<Vec<_>>>()?;
        feature_series(anchor.as_ref(), &runs, seen)?;
        current.check(previous.as_ref(), &runs)?;
        anchor = runs.pop();
    }
    Ok(anchor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_feature_series_may_resume_from_a_complete_link() {
        let previous = json!({"root":"out/review/start","recipe_sha256":"a",
            "lineage_sha256":"b","trial_sha256":"c"});
        let mut recipe = json!({"case":"feature_evolution","previous":previous,
            "builds":[{"task":"t","build_dir":"b"},{"task":"t1","build_dir":"b1"},{"task":"t2","build_dir":"b2"}]});
        let parse = |v: &Value| serde_json::from_value::<Experiment>(v.clone());
        let parsed = parse(&recipe).unwrap();
        assert_eq!(json!(parsed.previous()), previous);
        parsed.into_series().unwrap();
        recipe["builds"].as_array_mut().unwrap().pop();
        parse(&recipe).unwrap().into_series().unwrap();
        let mut founder = recipe.clone();
        founder.as_object_mut().unwrap().remove("previous");
        assert!(parse(&founder).unwrap().into_series().is_err());
        let mut replay_only = recipe.clone();
        replay_only["builds"].as_array_mut().unwrap().pop();
        assert!(parse(&replay_only).unwrap().into_series().is_err());
        recipe["case"] = json!("updater_evolution");
        assert!(parse(&recipe).unwrap().into_series().is_err());
        recipe["case"] = json!("feature_evolution");
        recipe["previous"]
            .as_object_mut()
            .unwrap()
            .remove("trial_sha256");
        assert!(parse(&recipe).is_err());
        assert!(pinned(Path::new("out/review/../../Cargo.toml"), "", 100).is_err());
    }
}
