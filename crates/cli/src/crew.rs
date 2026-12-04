//! Crew's flavours of Zeron's paths and ports (docs/crew/zgx-thin-port.md;
//! production's app: docs/crew/zgx-production.md, "The desktop app").
//!
//! This build runs Crew on upstream Zeron beside installs it must never touch:
//!
//! | install                 | data dir                       | IPC port     |
//! |-------------------------|--------------------------------|--------------|
//! | Crew 0.2 (`Crew.app`)   | `~/.crew`                      | 27958        |
//! | Crew Staging            | `~/.crew-staging`              | 27957        |
//! | Crew Canary (0.2.x)     | `~/.crew-upstream-canary`      | 27954        |
//! | legacy native profiles  | `~/.comet-native*`             | 27655        |
//! | Zeron, Zeron staging    | `~/.zeron`, `~/.zeron-staging` | 27654, 27871 |
//!
//! Its own folders are `.crew-zgx-*`, one per flavour ([`FLAVORS`]), which
//! `CREW_FLAVOR` picks at build time (any other value doesn't build):
//!
//! | flavour          | app                       | data dir                 | IPC port |
//! |------------------|---------------------------|--------------------------|----------|
//! | `zgx-dev`        | a development build       | `~/.crew-zgx-dev`        | 27960    |
//! | `zgx-canary`     | `Crew zgx Canary.app`     | `~/.crew-zgx-canary`     | 27959    |
//! | `zgx-production` | `Crew.app`, production's  | `~/.crew-zgx-production` | 27962    |
//!
//! (27961 is scripts/crew/local-backend's local Edge.)
//!
//! A data dir is refused when any folder on its path is named `.crew…`,
//! `.comet…` or `.zeron…` (other than `.crew-zgx-…`), whatever HOME or the
//! environment says: agent shells on a Crew machine inherit that Crew's
//! `ZERON_DATA_DIR` and `ZERON_IPC_PORT`, and an engine of this build opening
//! another install's store would migrate it in place. Production's folder and
//! port are refused to every other flavour, and theirs to production: its
//! store is the one with production's chats in it.

use std::path::{Component, Path, PathBuf};

/// A flavour's names: its app's, its engine's data dir and port, its links'.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flavor {
    /// `CREW_FLAVOR`'s value for it.
    pub name: &'static str,
    /// What its app is called: its bundle (scripts/crew/package-zgx-app), its
    /// windows and Settings → About.
    pub product: &'static str,
    /// Its data dir's name under HOME.
    pub data_dir_name: &'static str,
    /// Its engine's IPC port when nothing names one.
    pub ipc_port: u16,
    /// The app's own data (zgx's `app_data_dir`: its setup, windows and
    /// `ui.persist` state): the data dir's name, less the dot.
    pub app_id: &'static str,
    /// Its bundle's id (scripts/crew/package-zgx-app), which its links come
    /// under (zgx-desktop's application id).
    pub bundle_id: &'static str,
    /// The scheme of its links (a chat's "Copy link", a clicked banner),
    /// which its bundle registers: no link meant for another Crew, or for
    /// Zeron, opens here, and none of this build's opens there.
    pub url_scheme: &'static str,
    /// The Scaffold authority its engine signs in with when its data dir has
    /// no `crew-runtime.json` (apps/zeron/src/crew_runtime.rs).
    pub authority: Option<Authority>,
}

/// A Scaffold authority, in `crew-runtime.json`'s terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Authority {
    /// `edgeUrl`: the Edge the engine syncs through.
    pub edge_url: &'static str,
    /// `scaffoldUrl`: the Scaffold it signs in with.
    pub scaffold_url: &'static str,
    /// `projectScope`.
    pub project_scope: &'static str,
    /// `deploymentId`.
    pub deployment_id: &'static str,
    /// `sandboxRegion`: the one region it creates sandboxes in, whose Edge
    /// is `edge_url`.
    pub sandbox_region: &'static str,
}

/// Production Scaffold, through the zgx production Edge
/// (edge/wrangler.crew-zgx-production.jsonc names the same authority), with
/// sandboxes in the `harness` region, whose Edge production's Worker maps to
/// it (docs/crew/zgx-production.md).
pub const PRODUCTION_AUTHORITY: Authority = Authority {
    edge_url: "https://crew-zgx-edge-production.cgoggins.workers.dev",
    scaffold_url: "https://scaffold.internal.ashler.com",
    project_scope: "ashler-production",
    deployment_id: "ashler-production",
    sandbox_region: "harness",
};

/// A development build. Signed out and local until its data dir's
/// `crew-runtime.json` names an authority (scripts/crew/local-backend).
pub const DEV: Flavor = Flavor {
    name: "zgx-dev",
    product: "Crew (zgx dev)",
    data_dir_name: ".crew-zgx-dev",
    ipc_port: 27960,
    app_id: "crew-zgx-dev",
    bundle_id: "ai.ashler.crew.zgx-dev",
    url_scheme: "crew-zgx-dev",
    authority: None,
};

/// The packaged canary, on staging (its `crew-runtime.json`:
/// scripts/crew/local-backend staging-edge canary).
pub const CANARY: Flavor = Flavor {
    name: "zgx-canary",
    product: "Crew zgx Canary",
    data_dir_name: ".crew-zgx-canary",
    ipc_port: 27959,
    app_id: "crew-zgx-canary",
    bundle_id: "ai.ashler.crew.zgx-canary",
    url_scheme: "crew-zgx-canary",
    authority: None,
};

/// Production's app, which takes `Crew.app`'s place: production Scaffold's
/// out of the box ([`PRODUCTION_AUTHORITY`]), in folders, a port, a bundle id
/// and a scheme of its own (Crew 0.2's `Crew.app` is `ai.ashler.comet`, with
/// `comet` links).
pub const PRODUCTION: Flavor = Flavor {
    name: "zgx-production",
    product: "Crew",
    data_dir_name: ".crew-zgx-production",
    ipc_port: 27962,
    app_id: "crew-zgx-production",
    bundle_id: "ai.ashler.crew.zgx-production",
    url_scheme: "crew",
    authority: Some(PRODUCTION_AUTHORITY),
};

/// Every flavour.
pub const FLAVORS: &[Flavor] = &[DEV, CANARY, PRODUCTION];

/// The build's flavour's name: `CREW_FLAVOR`, else `zgx-dev`.
pub const FLAVOR: &str = match option_env!("CREW_FLAVOR") {
    Some(flavor) => flavor,
    None => "zgx-dev",
};

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// This build's flavour. A `CREW_FLAVOR` that names none doesn't build, so
/// a misspelt production build can't come out as a development one.
pub const THIS: Flavor = {
    let mut i = 0;
    loop {
        assert!(i < FLAVORS.len(), "CREW_FLAVOR must be zgx-dev, zgx-canary or zgx-production");
        if same(FLAVORS[i].name, FLAVOR) {
            break FLAVORS[i];
        }
        i += 1;
    }
};

/// The data dir's name under HOME.
pub const DATA_DIR_NAME: &str = THIS.data_dir_name;

/// The engine's IPC port when nothing names one.
pub const DEFAULT_IPC_PORT: u16 = THIS.ipc_port;

/// The app's own data (zgx's `app_data_dir`), apart for each flavour as the
/// engine's is.
pub const APP_ID: &str = THIS.app_id;

/// What this build is called where it says.
pub const PRODUCT: &str = THIS.product;

/// The id this build takes its links under (zgx-desktop's application id):
/// its bundle's.
pub const BUNDLE_ID: &str = THIS.bundle_id;

/// The scheme of this build's links.
pub const URL_SCHEME: &str = THIS.url_scheme;

/// The Scaffold authority this build signs in with when its data dir names
/// none: production's in a production build, else none.
pub const AUTHORITY: Option<Authority> = THIS.authority;

/// No Edge until Crew's sign-in lands: a loopback port nothing serves
/// (discard), so an engine of this build stays signed out and local and
/// never reaches Zeron's servers. `ZERON_EDGE_URL` names a real one (a local
/// `wrangler dev` of this branch's Edge).
pub const DEFAULT_EDGE_URL: &str = "http://127.0.0.1:9";

/// Folder-name prefixes that belong to other installs.
const OTHER_INSTALLS: &[&str] = &[".crew", ".comet", ".zeron"];

/// The prefix of this build's own folders.
const OURS: &str = ".crew-zgx-";

/// Whether `this` flavour's engine must keep out of `that` one's folder and
/// port: production's and every other's are apart both ways.
fn apart(this: &Flavor, that: &Flavor) -> bool {
    this.name != that.name && (this.name == PRODUCTION.name || that.name == PRODUCTION.name)
}

/// Why `port` can't be this build's engine's, if it can't.
pub fn port_refusal(port: u16) -> Option<String> {
    port_refusal_for(&THIS, port)
}

fn port_refusal_for(this: &Flavor, port: u16) -> Option<String> {
    let whose = match port {
        27654 | 27655 => "Zeron's".to_string(),
        27871 => "Zeron staging's".to_string(),
        27954..=27958 => "another Crew's".to_string(),
        _ => {
            let that = FLAVORS.iter().find(|that| that.ipc_port == port && apart(this, that))?;
            format!("{}'s", that.product)
        }
    };
    Some(format!("port {port} is {whose} engine's"))
}

/// Why `dir` can't be this build's data dir, if it can't: a folder on its
/// path (symlinks resolved) is another install's.
pub fn data_dir_refusal(dir: &Path) -> Option<String> {
    data_dir_refusal_for(&THIS, dir)
}

fn data_dir_refusal_for(this: &Flavor, dir: &Path) -> Option<String> {
    let dir = normalize(dir);
    dir.components().find_map(|component| {
        let Component::Normal(name) = component else {
            return None;
        };
        let name = name.to_string_lossy();
        let theirs = OTHER_INSTALLS.iter().any(|prefix| name.starts_with(prefix));
        let flavor_apart = FLAVORS.iter().any(|that| that.data_dir_name == name && apart(this, that));
        ((theirs && !name.starts_with(OURS)) || flavor_apart).then(|| {
            format!(
                "{} is inside {name}, another Crew or Zeron install's",
                dir.display()
            )
        })
    })
}

/// Why an engine at `dir` on `port` can't be this build's, if it can't.
pub fn refusal(dir: &Path, port: u16) -> Option<String> {
    port_refusal(port).or_else(|| data_dir_refusal(dir))
}

/// Stops this process when `dir`/`port` belong to another install: the
/// guard every engine start of this build goes through.
pub fn exit_if_refused(dir: &Path, port: u16) {
    if let Some(why) = refusal(dir, port) {
        eprintln!("refusing to start: {why} (a Crew {FLAVOR} build; docs/crew/zgx-thin-port.md)");
        std::process::exit(78);
    }
}

/// `path` with symlinks resolved where it exists, and `.`/`..` folded
/// lexically where it doesn't (a data dir is often not made yet).
fn normalize(path: &Path) -> PathBuf {
    if let Ok(real) = std::fs::canonicalize(path) {
        return real;
    }
    let mut folded = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                folded.pop();
            }
            other => folded.push(other),
        }
    }
    // The nearest existing ancestor, resolved, with the rest put back on.
    let mut existing = folded.clone();
    let mut rest = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name().map(ToOwned::to_owned) else {
            return folded;
        };
        rest.push(name);
        if !existing.pop() {
            return folded;
        }
    }
    let mut real = std::fs::canonicalize(&existing).unwrap_or(existing);
    real.extend(rest.into_iter().rev());
    real
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_installs_folders_and_their_insides_are_refused() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        for name in [
            ".crew",
            ".crew-staging",
            ".crew-upstream-canary",
            ".crew-staging-mcp-95e5",
            ".comet-native",
            ".comet-native-staging",
            ".zeron",
            ".zeron-staging",
        ] {
            assert!(data_dir_refusal(&home.join(name)).is_some(), "{name}");
            assert!(data_dir_refusal(&home.join(name).join("profiles/x")).is_some(), "{name}/…");
        }
    }

    #[test]
    fn relative_tricks_dont_get_past_the_refusal() {
        let home = tempfile::tempdir().unwrap();
        let sneaky = home.path().join(".crew-zgx-dev/../.crew-staging");
        assert!(data_dir_refusal(&sneaky).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_to_another_install_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        std::fs::create_dir(home.join(".crew-staging")).unwrap();
        std::os::unix::fs::symlink(home.join(".crew-staging"), home.join("innocent")).unwrap();
        assert!(data_dir_refusal(&home.join("innocent")).is_some());
        assert!(data_dir_refusal(&home.join("innocent/sub")).is_some());
    }

    #[test]
    fn this_builds_folders_and_unrelated_ones_are_allowed() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        for name in [".crew-zgx-dev", ".crew-zgx-canary", "elsewhere", "crew-notes"] {
            assert!(data_dir_refusal_for(&DEV, &home.join(name)).is_none(), "{name}");
        }
    }

    #[test]
    fn other_engines_ports_are_refused() {
        for port in [27654, 27655, 27871, 27954, 27955, 27956, 27957, 27958] {
            for flavor in FLAVORS {
                assert!(port_refusal_for(flavor, port).is_some(), "{port} ({})", flavor.name);
            }
        }
        for port in [27959, 27960, 27961] {
            assert!(port_refusal_for(&DEV, port).is_none(), "{port}");
        }
        assert!(port_refusal(DEFAULT_IPC_PORT).is_none());
    }

    /// Production's store is production's chats: no other flavour's engine
    /// opens it or takes its port (an agent shell in Crew.app inherits both),
    /// and production's engine opens no other's. The canary and development
    /// builds share as they always have.
    #[test]
    fn production_and_the_other_flavours_keep_apart() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        for this in FLAVORS {
            assert!(data_dir_refusal_for(this, &home.join(this.data_dir_name)).is_none(), "{}", this.name);
            assert!(port_refusal_for(this, this.ipc_port).is_none(), "{}", this.name);
            for that in FLAVORS.iter().filter(|that| that.name != this.name) {
                let apart = this.name == PRODUCTION.name || that.name == PRODUCTION.name;
                let dir = home.join(that.data_dir_name).join("profiles");
                assert_eq!(data_dir_refusal_for(this, &dir).is_some(), apart, "{} in {}", this.name, that.name);
                assert_eq!(port_refusal_for(this, that.ipc_port).is_some(), apart, "{} on {}", this.name, that.name);
            }
        }
        let why = port_refusal_for(&CANARY, PRODUCTION.ipc_port).unwrap();
        assert_eq!(why, "port 27962 is Crew's engine's");
    }

    /// Each flavour's names are its own: none shares a folder, port, bundle
    /// id or scheme with another, or with an install it must keep out of.
    #[test]
    fn every_flavour_s_names_are_its_own() {
        let field = |pick: fn(&Flavor) -> String| {
            let mut all: Vec<String> = FLAVORS.iter().map(pick).collect();
            all.sort();
            all.dedup();
            all.len()
        };
        for pick in [
            (|f: &Flavor| f.name.to_string()) as fn(&Flavor) -> String,
            |f: &Flavor| f.product.to_string(),
            |f: &Flavor| f.data_dir_name.to_string(),
            |f: &Flavor| f.ipc_port.to_string(),
            |f: &Flavor| f.app_id.to_string(),
            |f: &Flavor| f.bundle_id.to_string(),
            |f: &Flavor| f.url_scheme.to_string(),
        ] {
            assert_eq!(field(pick), FLAVORS.len());
        }
        for flavor in FLAVORS {
            assert!(flavor.data_dir_name.starts_with(OURS), "{}", flavor.name);
            // The app's own data follows the flavour too: its name is the
            // data dir's, less the dot.
            assert_eq!(Some(flavor.app_id), flavor.data_dir_name.strip_prefix('.'), "{}", flavor.name);
            // scripts/crew/local-backend's local Edge.
            assert_ne!(flavor.ipc_port, 27961, "{}", flavor.name);
            // Crew 0.2's apps' and Zeron's schemes (`Crew.app`: `comet`).
            for theirs in ["comet", "comet-staging", "crew-staging", "crew-upstream-canary", "zeron"] {
                assert_ne!(flavor.url_scheme, theirs, "{}", flavor.name);
            }
        }
    }

    /// A production build is production Scaffold's out of the box, as the
    /// production Edge's own configuration names it; the others come with
    /// no authority.
    #[test]
    fn production_comes_with_production_scaffold() {
        assert_eq!(PRODUCTION.authority, Some(PRODUCTION_AUTHORITY));
        assert_eq!((DEV.authority, CANARY.authority), (None, None));
        let edge = include_str!("../../../edge/wrangler.crew-zgx-production.jsonc");
        for line in [
            "\"name\": \"crew-zgx-edge-production\"".to_string(),
            format!("\"SCAFFOLD_CONTROL_PLANE_URL\": \"{}\"", PRODUCTION_AUTHORITY.scaffold_url),
            format!("\"SCAFFOLD_PROJECT_SCOPE\": \"{}\"", PRODUCTION_AUTHORITY.project_scope),
            format!("\"SCAFFOLD_DEPLOYMENT_ID\": \"{}\"", PRODUCTION_AUTHORITY.deployment_id),
        ] {
            assert!(edge.contains(&line), "{line}");
        }
        assert_eq!(
            PRODUCTION_AUTHORITY.edge_url,
            "https://crew-zgx-edge-production.cgoggins.workers.dev",
            "the Worker's own workers.dev origin"
        );
    }

    /// The packaged apps' bundles are named, and built, as their flavours,
    /// without Zeron's member-card scenes.
    #[test]
    fn the_packaged_apps_are_their_flavours() {
        let script = include_str!("../../../scripts/crew/package-zgx-app");
        for flavor in [CANARY, PRODUCTION] {
            for line in [
                format!("FLAVOR={}", flavor.name),
                format!("APP_NAME=\"{}\"", flavor.product),
                format!("BUNDLE_ID=\"{}\"", flavor.bundle_id),
                format!("URL_SCHEME=\"{}\"", flavor.url_scheme),
            ] {
                assert!(script.contains(&line), "{}: {line}", flavor.name);
            }
        }
        assert!(script.contains("--exclude '/parallax-scenes/'"), "no member-card scenes");
    }

    /// The ids every flavour's links come under are reverse-DNS, as
    /// zgx-desktop's `application_id` requires (else the app wouldn't start).
    #[test]
    fn the_links_id_is_reverse_dns() {
        for id in FLAVORS.iter().map(|flavor| flavor.bundle_id) {
            let pieces: Vec<&str> = id.split('.').collect();
            assert!(pieces.len() >= 2, "{id}");
            assert!(
                pieces.iter().all(|p| p.starts_with(|c: char| c.is_ascii_alphabetic())
                    && p.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')),
                "{id}"
            );
        }
    }

    #[test]
    fn the_defaults_are_this_builds_own() {
        let home = tempfile::tempdir().unwrap();
        assert!(refusal(&home.path().join(DATA_DIR_NAME), DEFAULT_IPC_PORT).is_none());
        assert!(DATA_DIR_NAME.starts_with(OURS));
        assert_eq!(Some(APP_ID), DATA_DIR_NAME.strip_prefix('.'));
        assert!(FLAVORS.contains(&THIS));
    }
}
