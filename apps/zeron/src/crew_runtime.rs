//! Crew: the Scaffold authority an engine of this build signs in with
//! (docs/crew/zgx-thin-port.md, slice 2), from `<data_dir>/crew-runtime.json`
//! in Crew's shape:
//!
//! ```json
//! { "edgeUrl": "http://127.0.0.1:8787", "scaffoldUrl": "https://scaffold.example",
//!   "projectScope": "project", "deploymentId": "optional", "sandboxRegion": "optional" }
//! ```
//!
//! `sandboxRegion` (this port's own) names the Scaffold region whose Edge is
//! `edgeUrl`: the only region this engine creates sandboxes in. Without it,
//! it creates none (crew_cloud.rs).
//!
//! That file, in the data dir `zeron_cli::crew` resolved and allowed, is the
//! only source: no environment variable names the authority or its Edge
//! (not `COMET_*`, `CREW_*`, nor `ZERON_EDGE_URL`, which the file's `edgeUrl`
//! replaces), so a shell that inherited another Crew's environment can't point
//! this engine at that Crew's backend. Fields Crew also writes (`ipcPort`, …)
//! aren't read: the data dir and port stay `zeron_cli::crew`'s.
//!
//! Without the file, the authority this build comes with
//! (`zeron_cli::crew::AUTHORITY`): a production build's is production
//! Scaffold's, read as if the file named it, so production's app signs in
//! there as installed. Other builds come with none, so the engine is as it
//! was: signed out and local, no Edge. A file that can't be used stops the
//! engine (as another install's data dir does) rather than leave it running
//! without the authority it names.
//!
//! Nor may it name another Crew's Edge, whatever else it says (isolation
//! rule 5): an engine of this build syncing there would be a second writer
//! in rooms that other Crew versions use ([`OTHER_EDGES`]).

use std::path::Path;

use zeron_engine::EngineConfig;
use zeron_engine::scaffold_auth::{ScaffoldConfig, normalized_origin};

/// The file's name in the data dir.
pub const FILE: &str = "crew-runtime.json";

/// Other Crews' Edges: Crew Staging's, Crew's (native and legacy), and Crew
/// Canary's local one. Never this build's.
pub const OTHER_EDGES: &[&str] = &[
    "https://comet-staging.internal.ashler.com",
    "https://crew.internal.ashler.com",
    "https://comet.internal.ashler.com",
    "http://127.0.0.1:27941",
    "http://localhost:27941",
    "http://[::1]:27941",
];

/// A data dir's Crew runtime: the Scaffold authority and its Edge.
#[derive(Debug, Clone)]
pub struct CrewRuntime {
    /// The Edge (an exact origin), the engine's and the authority's.
    pub edge_url: String,
    pub scaffold: ScaffoldConfig,
}

/// `data_dir`'s Crew runtime, if it has one: its file's, else this build's
/// own.
pub fn load(data_dir: &Path) -> Result<Option<CrewRuntime>, String> {
    load_with(data_dir, zeron_cli::crew::AUTHORITY)
}

/// [`load`], for a build that comes with `built_in`.
fn load_with(data_dir: &Path, built_in: Option<zeron_cli::crew::Authority>) -> Result<Option<CrewRuntime>, String> {
    let path = data_dir.join(FILE);
    let (value, source) = match std::fs::read(&path) {
        Ok(bytes) => {
            let value = serde_json::from_slice(&bytes)
                .map_err(|_| format!("{} is invalid: not JSON", path.display()))?;
            (value, path.display().to_string())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => match built_in {
            Some(authority) => (built_in_json(&authority), "this build's own authority".to_string()),
            None => return Ok(None),
        },
        Err(error) => return Err(format!("can't read {}: {error}", path.display())),
    };
    parse(&value, &source).map(Some)
}

/// A built-in authority as its file would say it.
fn built_in_json(authority: &zeron_cli::crew::Authority) -> serde_json::Value {
    serde_json::json!({
        "edgeUrl": authority.edge_url,
        "scaffoldUrl": authority.scaffold_url,
        "projectScope": authority.project_scope,
        "deploymentId": authority.deployment_id,
        "sandboxRegion": authority.sandbox_region,
    })
}

/// The runtime `value` names, checked as a file's is (`source` names it).
fn parse(value: &serde_json::Value, source: &str) -> Result<CrewRuntime, String> {
    let invalid = |why: &str| format!("{source} is invalid: {why}");
    let fields = value.as_object().ok_or_else(|| invalid("not a JSON object"))?;
    let text = |name: &str| -> Result<Option<String>, String> {
        match fields.get(name) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::String(text)) if !text.trim().is_empty() => {
                Ok(Some(text.trim().to_string()))
            }
            Some(_) => Err(invalid(&format!("{name} must be a nonblank string"))),
        }
    };
    let required = |name: &str| text(name)?.ok_or_else(|| invalid(&format!("{name} is missing")));
    let origin = |name: &str| -> Result<String, String> {
        normalized_origin(&required(name)?).map_err(|_| {
            invalid(&format!(
                "{name} must be an https origin (or loopback http), with no path, query or credentials"
            ))
        })
    };
    let edge_url = origin("edgeUrl")?;
    if OTHER_EDGES.contains(&edge_url.as_str()) {
        return Err(invalid(&format!("{edge_url} is another Crew's Edge")));
    }
    let mut scaffold = ScaffoldConfig::new(origin("scaffoldUrl")?, &edge_url, required("projectScope")?);
    scaffold.deployment_id = text("deploymentId")?;
    // Platform's region names (`^[a-z0-9][a-z0-9-]{0,62}$`).
    scaffold.sandbox_region = text("sandboxRegion")?;
    if scaffold.sandbox_region.as_deref().is_some_and(|region| {
        region.len() > 63
            || !region.bytes().enumerate().all(|(index, byte)| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || (index > 0 && byte == b'-')
            })
    }) {
        return Err(invalid("sandboxRegion must be a Scaffold region name"));
    }
    Ok(CrewRuntime { edge_url, scaffold })
}

/// Put `config`'s data dir's Crew runtime, if it has one, in charge: Scaffold
/// mode on its Edge, with no WorkOS client and no development bearer.
pub fn apply(config: &mut EngineConfig) -> Result<(), String> {
    let Some(runtime) = load(&config.data_dir)? else {
        return Ok(());
    };
    if config
        .edge_token
        .as_deref()
        .is_some_and(|token| !token.trim().is_empty())
    {
        return Err(format!(
            "a development bearer (ZERON_EDGE_TOKEN) and the Scaffold authority in {} can't be used together",
            config.data_dir.join(FILE).display()
        ));
    }
    if config.edge_url.trim_end_matches('/') != runtime.edge_url {
        tracing::info!(edge = %runtime.edge_url, "{FILE} names the Edge; ZERON_EDGE_URL is not used");
    }
    config.edge_url = runtime.edge_url;
    config.edge_token = None;
    config.workos_client_id = None;
    config.org_id = None;
    config.scaffold = Some(runtime.scaffold);
    // (A sandbox host's device is the command line's: crew_cli.rs.)
    Ok(())
}

/// Keep a launch's authority in `config`'s data dir when it has none yet, in
/// Crew's shape with its `ipcPort`, as Crew's engine keeps it: a person's
/// host launched with its authority on the command line (a devbox; ashler-
/// platform `skills/devbox`) starts the same way again, and that setup checks
/// the coordinates by it before it adopts the host's device. An existing
/// file is never rewritten: the command line must match it instead
/// (crew_cli.rs). `true` when written.
pub fn keep(config: &EngineConfig) -> Result<bool, String> {
    let Some(scaffold) = &config.scaffold else { return Ok(false) };
    let path = config.data_dir.join(FILE);
    if path.exists() {
        return Ok(false);
    }
    let mut fields = serde_json::Map::new();
    fields.insert("edgeUrl".into(), scaffold.edge_origin.clone().into());
    fields.insert("scaffoldUrl".into(), scaffold.control_origin.clone().into());
    fields.insert("projectScope".into(), scaffold.project_scope.clone().into());
    if let Some(deployment) = &scaffold.deployment_id {
        fields.insert("deploymentId".into(), deployment.clone().into());
    }
    fields.insert("ipcPort".into(), config.ipc_port.into());
    let why = |error: &dyn std::fmt::Display| format!("can't keep {}: {error}", path.display());
    std::fs::create_dir_all(&config.data_dir).map_err(|e| why(&e))?;
    let bytes = serde_json::to_vec_pretty(&fields).map_err(|e| why(&e))?;
    let mut file = tempfile::NamedTempFile::new_in(&config.data_dir).map_err(|e| why(&e))?;
    std::io::Write::write_all(&mut file, &bytes).map_err(|e| why(&e))?;
    file.as_file().sync_all().map_err(|e| why(&e))?;
    match file.persist_noclobber(&path) {
        Ok(_) => Ok(true),
        // Another start kept it first: theirs stands.
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(why(&error.error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A devbox's launch is kept once, in Crew's shape with its port, and
    /// reads back as the same authority; a kept file is never rewritten.
    #[test]
    fn a_launch_s_authority_is_kept_once_in_crew_s_shape() {
        let dir = tempfile::tempdir().unwrap();
        let mut scaffold = ScaffoldConfig::new(
            "https://scaffold-staging.internal.ashler.com",
            "https://crew-zgx-edge-staging.cgoggins.workers.dev",
            "ashler-staging",
        );
        scaffold.deployment_id = Some("ashler-staging".into());
        let config = EngineConfig {
            data_dir: dir.path().to_path_buf(),
            edge_url: scaffold.edge_origin.clone(),
            edge_token: None,
            ipc_port: 27959,
            default_harness: zeron_engine::HarnessId::ClaudeCode,
            org_id: None,
            workos_client_id: None,
            scaffold: Some(scaffold.clone()),
            device: None,
        };
        assert!(keep(&config).unwrap());
        let kept: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.path().join(FILE)).unwrap()).unwrap();
        assert_eq!(
            kept,
            serde_json::json!({
                "edgeUrl": "https://crew-zgx-edge-staging.cgoggins.workers.dev",
                "scaffoldUrl": "https://scaffold-staging.internal.ashler.com",
                "projectScope": "ashler-staging", "deploymentId": "ashler-staging", "ipcPort": 27959,
            })
        );
        let loaded = load(dir.path()).unwrap().unwrap();
        assert_eq!((loaded.edge_url.as_str(), loaded.scaffold.control_origin.as_str()), (scaffold.edge_origin.as_str(), scaffold.control_origin.as_str()));
        assert_eq!(loaded.scaffold.deployment_id.as_deref(), Some("ashler-staging"));
        let mut other = config.clone();
        other.ipc_port = 1;
        assert!(!keep(&other).unwrap(), "a kept file is never rewritten");
        assert!(!keep(&EngineConfig { scaffold: None, ..config }).unwrap());
    }

    fn write(dir: &Path, json: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(FILE), json).unwrap();
    }

    fn config(data_dir: &Path) -> EngineConfig {
        EngineConfig {
            data_dir: data_dir.to_path_buf(),
            edge_url: "https://comet-staging.internal.example".into(),
            edge_token: None,
            ipc_port: 27960,
            default_harness: zeron_engine::HarnessId::Mock,
            org_id: Some("inherited-org".into()),
            workos_client_id: Some("client_inherited".into()),
            scaffold: None,
            device: None,
        }
    }

    #[test]
    fn without_the_file_the_engine_is_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let mut resolved = config(dir.path());
        apply(&mut resolved).unwrap();
        assert!(resolved.scaffold.is_none());
        assert_eq!(resolved.edge_url, "https://comet-staging.internal.example");
        assert_eq!(resolved.workos_client_id.as_deref(), Some("client_inherited"));
    }

    /// A production build without the file signs in with production
    /// Scaffold, through the zgx production Edge, its sandboxes in
    /// `harness`; a file still names what it names.
    #[test]
    fn a_production_build_comes_with_production_scaffold() {
        let dir = tempfile::tempdir().unwrap();
        let production = Some(zeron_cli::crew::PRODUCTION_AUTHORITY);
        let runtime = load_with(dir.path(), production).unwrap().expect("production's own");
        assert_eq!(runtime.edge_url, "https://crew-zgx-edge-production.cgoggins.workers.dev");
        let scaffold = &runtime.scaffold;
        assert_eq!(
            (scaffold.control_origin.as_str(), scaffold.edge_origin.as_str(), scaffold.project_scope.as_str()),
            ("https://scaffold.internal.ashler.com", runtime.edge_url.as_str(), "ashler-production")
        );
        assert_eq!(scaffold.deployment_id.as_deref(), Some("ashler-production"));
        assert_eq!(scaffold.sandbox_region.as_deref(), Some("harness"));
        assert!(!dir.path().join(FILE).exists(), "nothing is written");
        // Never the authority of another Crew (0.2's production Edge).
        assert!(!OTHER_EDGES.contains(&runtime.edge_url.as_str()));
        write(
            dir.path(),
            r#"{"edgeUrl":"http://127.0.0.1:8787","scaffoldUrl":"https://scaffold.example","projectScope":"ours"}"#,
        );
        let file = load_with(dir.path(), production).unwrap().unwrap();
        assert_eq!((file.edge_url.as_str(), file.scaffold.project_scope.as_str()), ("http://127.0.0.1:8787", "ours"));
        write(dir.path(), "{");
        assert!(load_with(dir.path(), production).is_err(), "a file it can't use still stops it");
        // A development build (these tests') comes with none.
        assert!(load(tempfile::tempdir().unwrap().path()).unwrap().is_none());
    }

    #[test]
    fn the_file_names_the_authority_and_its_edge() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            r#"{"edgeUrl":"http://127.0.0.1:8787/","scaffoldUrl":"https://scaffold.example",
                "projectScope":" project-a ","deploymentId":"deployment-1","ipcPort":27957,
                "sandboxRegion":"harness-zgx","scaffoldRuntimeArtifact":{"unknown":"ignored"}}"#,
        );
        let mut resolved = config(dir.path());
        apply(&mut resolved).unwrap();
        assert_eq!(resolved.edge_url, "http://127.0.0.1:8787");
        let scaffold = resolved.scaffold.expect("Scaffold mode");
        assert_eq!(scaffold.control_origin, "https://scaffold.example");
        assert_eq!(scaffold.edge_origin, "http://127.0.0.1:8787");
        assert_eq!(scaffold.project_scope, "project-a");
        assert_eq!(scaffold.deployment_id.as_deref(), Some("deployment-1"));
        assert_eq!(scaffold.sandbox_region.as_deref(), Some("harness-zgx"));
        assert!(resolved.workos_client_id.is_none() && resolved.org_id.is_none());
        assert!(resolved.edge_token.is_none() && resolved.device.is_none());
        // The data dir and port are slice 1's, whatever the file says.
        assert_eq!(resolved.ipc_port, 27960);
        assert_eq!(resolved.data_dir, dir.path());
    }

    #[test]
    fn a_file_it_cant_use_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let good = serde_json::json!({
            "edgeUrl": "https://edge.example", "scaffoldUrl": "https://scaffold.example",
            "projectScope": "project",
        });
        let mut cases = vec!["{".to_string(), "[]".to_string()];
        for (field, value) in [
            ("edgeUrl", serde_json::Value::Null),
            ("scaffoldUrl", serde_json::json!(" ")),
            ("projectScope", serde_json::json!(7)),
            ("deploymentId", serde_json::json!("")),
            // A region is Platform's name for one, nothing else.
            ("sandboxRegion", serde_json::json!("Harness ZGX")),
            ("sandboxRegion", serde_json::json!("-harness")),
            ("sandboxRegion", serde_json::json!(["harness-zgx"])),
            // Only https origins (or loopback http) are authority configuration.
            ("edgeUrl", serde_json::json!("http://edge.example")),
            ("scaffoldUrl", serde_json::json!("https://scaffold.example/oauth")),
            ("scaffoldUrl", serde_json::json!("https://user@scaffold.example")),
            // Never another Crew's Edge, however it's spelled.
            ("edgeUrl", serde_json::json!("https://comet-staging.internal.ashler.com")),
            ("edgeUrl", serde_json::json!("https://Crew.Internal.Ashler.com:443/")),
            ("edgeUrl", serde_json::json!("https://comet.internal.ashler.com")),
            ("edgeUrl", serde_json::json!("http://127.0.0.1:27941")),
            ("edgeUrl", serde_json::json!("http://localhost:27941/")),
        ] {
            let mut file = good.clone();
            file[field] = value;
            cases.push(file.to_string());
        }
        for case in cases {
            write(dir.path(), &case);
            assert!(load(dir.path()).is_err(), "{case}");
            let mut resolved = config(dir.path());
            assert!(apply(&mut resolved).is_err(), "{case}");
        }
        write(dir.path(), &good.to_string());
        let mut resolved = config(dir.path());
        resolved.edge_token = Some("dev@org".into());
        assert!(apply(&mut resolved).is_err(), "never with a development bearer");
    }

    /// Only the data dir's own file counts: not one beside it, above it, or in
    /// the data dir another Crew's environment names — and no `COMET_*`,
    /// `CREW_*` or `ZERON_EDGE_URL` names an authority or its Edge. Checked
    /// in a child process ([`child`]) given a Crew Staging-like environment.
    #[test]
    fn only_the_data_dirs_file_counts_whatever_the_environment_says() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let elsewhere = root.path().join("parent-crew");
        std::fs::create_dir_all(&data).unwrap();
        let theirs = r#"{"edgeUrl":"https://their-edge.example","scaffoldUrl":"https://their-scaffold.example","projectScope":"theirs"}"#;
        write(root.path(), theirs);
        write(&elsewhere, theirs);
        let resolve = || {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "crew_runtime::tests::child", "--nocapture", "--test-threads=1"])
                .env_clear()
                .env("CREW_RUNTIME_TEST_CHILD", "1")
                .env("HOME", root.path())
                .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                .env("ZERON_DATA_DIR", &data)
                .env("ZERON_IPC_PORT", "27961")
                .env("ZERON_EDGE_URL", "https://zeron-edge.example")
                .env("COMET_DATA_DIR", &elsewhere)
                .env("COMET_EDGE_URL", "https://comet-edge.example")
                .env("COMET_SCAFFOLD_URL", "https://comet-scaffold.example")
                .env("CREW_CONTROL_ORIGIN", "https://crew-scaffold.example")
                .env("COMET_PROJECT_SCOPE", "comet-project")
                .env("CREW_PROJECT_SCOPE", "crew-project")
                .env("COMET_DEPLOYMENT_ID", "comet-deployment")
                .env("CREW_DEPLOYMENT_ID", "crew-deployment")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            // With --nocapture, libtest prints the child's line after its own
            // "test crew_runtime::tests::child ... " on the same line.
            let line = stdout
                .lines()
                .find_map(|line| line.split_once("resolved: ").map(|(_, json)| json))
                .unwrap_or_else(|| panic!("child: {output:?}"));
            serde_json::from_str::<serde_json::Value>(line).unwrap()
        };
        let none = resolve();
        assert_eq!(none["scaffold"], serde_json::Value::Null, "{none}");
        assert_eq!(none["dataDir"], data.to_string_lossy().as_ref());

        write(
            &data,
            r#"{"edgeUrl":"http://127.0.0.1:8787","scaffoldUrl":"https://scaffold.example","projectScope":"ours"}"#,
        );
        let ours = resolve();
        assert_eq!(ours["edge"], "http://127.0.0.1:8787", "{ours}");
        assert_eq!(
            ours["scaffold"],
            serde_json::json!(["https://scaffold.example", "http://127.0.0.1:8787", "ours", null]),
        );
        assert_eq!(ours["workos"], serde_json::Value::Null);
    }

    /// [`only_the_data_dirs_file_counts_whatever_the_environment_says`]'s child:
    /// the configuration `zeron-engine` would start with, as JSON.
    #[test]
    fn child() {
        if std::env::var_os("CREW_RUNTIME_TEST_CHILD").is_none() {
            return;
        }
        let config = crate::engine_config_from_env();
        let scaffold = config.scaffold.map(|scaffold| {
            serde_json::json!([scaffold.control_origin, scaffold.edge_origin, scaffold.project_scope, scaffold.deployment_id])
        });
        let resolved = serde_json::json!({
            "dataDir": config.data_dir, "edge": config.edge_url, "scaffold": scaffold,
            "workos": config.workos_client_id,
        });
        println!("resolved: {resolved}");
    }
}
