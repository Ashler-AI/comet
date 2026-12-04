//! Crew's release feeds (docs/crew/zgx-thin-port.md, "Updates"): what the Crew
//! zgx Canary app, and production's Crew.app (docs/crew/zgx-production.md,
//! "The desktop app"), update themselves from, in place of Zeron's public
//! feed. Each flavour has its own, on its own Edge: [`Feed::this_build`].
//!
//! - Private: every request carries the Crew sign-in of the engine on this
//!   computer, to `{edge}/api/releases/<file>` (the Edge's authenticated
//!   route, served from crew-zgx's own bucket). Never a public feed, and
//!   never `ZERON_RELEASES_URL`.
//! - One channel: no beta and no `latest.txt`. A manifest with a file that
//!   has no SHA-256 is refused, and so is a download without one.
//! - Trust is pinned at build time, never taken from the feed. Before a
//!   staged app runs (its `--version`) or replaces anything, it must be this
//!   app's bundle (identifier, executable), and both it and its engine must
//!   be signed with a Developer ID of the team this build was signed by
//!   (`CREW_ZGX_SIGNING_TEAM`, the release workflow's) and notarized
//!   (Gatekeeper). A build without the pin, such as a local one, stages
//!   nothing.
//!
//! The crate is upstream's until a process [`configure`]s the feed: the app
//! (src/about.rs), with a token it borrows from its engine
//! (`UpdateAccessToken`), and that engine, with its own sign-in.

use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context as _, bail};
use futures::StreamExt as _;
use futures::future::BoxFuture;

use crate::{Channel, Manifest, parse_version};

/// The Crew zgx Canary's names in its feed, as the packager
/// (scripts/crew/package-zgx-app) and the release workflow write them.
pub const CANARY_MANIFEST: &str = "desktop-zgx-canary-manifest.json";
pub const CANARY_ARTIFACT_PREFIX: &str = "crew-zgx-canary";
pub const CANARY_BUNDLE: &str = "Crew zgx Canary.app";
pub const CANARY_BUNDLE_ID: &str = "ai.ashler.crew.zgx-canary";

/// Production's Crew.app's names in its feed (the production Edge's own
/// bucket), as the packager and the release workflow write them.
pub const PRODUCTION_MANIFEST: &str = "desktop-zgx-production-manifest.json";
pub const PRODUCTION_ARTIFACT_PREFIX: &str = "crew-zgx-production";
pub const PRODUCTION_BUNDLE: &str = "Crew.app";
pub const PRODUCTION_BUNDLE_ID: &str = "ai.ashler.crew.zgx-production";

/// The flavour this build was built as (`zeron_cli::crew::FLAVOR`'s source).
const FLAVOR: Option<&str> = option_env!("CREW_FLAVOR");

/// The Developer ID team this build was signed by, pinned when it was built.
const SIGNING_TEAM: Option<&str> = option_env!("CREW_ZGX_SIGNING_TEAM");

/// One request's bearer: the Crew sign-in of the engine on this computer.
pub type AccessTokenProvider =
    Arc<dyn Fn() -> BoxFuture<'static, anyhow::Result<String>> + Send + Sync>;

/// A Crew app's feed.
#[derive(Clone)]
pub struct Feed {
    /// The manifest's file name.
    pub manifest: &'static str,
    /// The app tarball's name, before `-<version>-macos-<arch>-app.tar.gz`.
    pub artifact_prefix: &'static str,
    /// The bundle the tarball holds: this app's own name.
    pub bundle: &'static str,
    /// Its `CFBundleIdentifier`. Its engine is signed as `<id>.engine`.
    pub bundle_id: &'static str,
    pub token: AccessTokenProvider,
}

impl Feed {
    /// The Crew zgx Canary's.
    pub fn canary(token: AccessTokenProvider) -> Self {
        Self {
            manifest: CANARY_MANIFEST,
            artifact_prefix: CANARY_ARTIFACT_PREFIX,
            bundle: CANARY_BUNDLE,
            bundle_id: CANARY_BUNDLE_ID,
            token,
        }
    }

    /// Production's Crew.app's.
    pub fn production(token: AccessTokenProvider) -> Self {
        Self {
            manifest: PRODUCTION_MANIFEST,
            artifact_prefix: PRODUCTION_ARTIFACT_PREFIX,
            bundle: PRODUCTION_BUNDLE,
            bundle_id: PRODUCTION_BUNDLE_ID,
            token,
        }
    }

    /// A build of `flavor`'s (`CREW_FLAVOR`): production's own, else the
    /// canary's (a development build follows it, and installs nothing: it
    /// has no signing team).
    pub fn of_flavor(flavor: Option<&str>, token: AccessTokenProvider) -> Self {
        match flavor {
            Some("zgx-production") => Self::production(token),
            _ => Self::canary(token),
        }
    }

    /// This build's: the app's and its engine's are the same, as both are
    /// built as one flavour (scripts/crew/package-zgx-app).
    pub fn this_build(token: AccessTokenProvider) -> Self {
        Self::of_flavor(FLAVOR, token)
    }
}

/// A token from a blocking call (the app's: a call to its engine on a
/// connection of its own), made off the async workers.
pub fn blocking_token(
    call: impl Fn() -> Result<String, String> + Send + Sync + 'static,
) -> AccessTokenProvider {
    let call = Arc::new(call);
    Arc::new(move || {
        let call = call.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || call())
                .await
                .context("asking for the sign-in stopped")?
                .map_err(anyhow::Error::msg)
        })
    })
}

static FEED: RwLock<Option<Feed>> = RwLock::new(None);

/// Follow `feed` from now on, in this whole process.
pub fn configure(feed: Feed) {
    *FEED.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(feed);
}

/// The feed this process follows, once [`configure`]d.
pub fn feed() -> Option<Feed> {
    FEED.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
}

/// `{origin}/api/releases`: the Edge's private route. The Edge must be an
/// exact origin, HTTPS unless it's this computer.
pub(crate) fn release_base(edge_url: &str) -> anyhow::Result<String> {
    let mut url = reqwest::Url::parse(edge_url.trim()).context("invalid Crew Edge URL")?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]" | "::1"));
    anyhow::ensure!(
        url.host_str().is_some()
            && (url.scheme() == "https" || (url.scheme() == "http" && local))
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && matches!(url.path(), "" | "/"),
        "Crew's Edge must be an exact HTTPS origin (HTTP only on this computer), not {edge_url}"
    );
    url.set_path("/api/releases");
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// The app tarball for `version`.
pub(crate) fn artifact(feed: &Feed, version: &str) -> String {
    let (_, arch) = crate::platform_key();
    format!("{}-{version}-macos-{arch}-app.tar.gz", feed.artifact_prefix)
}

/// The bundle a staged update holds: the feed's, else Zeron's.
pub(crate) fn bundle_name() -> &'static str {
    feed().map_or("Zeron.app", |feed| feed.bundle)
}

/// The sign-in for one request. A failure says what happened (the app's
/// engine not running yet, as while it restarts onto an update, isn't the
/// same as being signed out: 2026-11-30).
async fn token(feed: &Feed) -> anyhow::Result<String> {
    let token = (feed.token)()
        .await
        .context("Couldn't borrow the engine's sign-in for updates")?;
    anyhow::ensure!(!token.trim().is_empty(), "Sign in to Crew to check for or download updates");
    Ok(token)
}

/// The newest release in `feed`, read with the engine's sign-in.
pub(crate) async fn fetch_latest(feed: &Feed, edge_url: &str) -> anyhow::Result<Manifest> {
    let url = format!("{}/{}", release_base(edge_url)?, feed.manifest);
    let bearer = token(feed).await?;
    let body = fetch_metadata(
        &url,
        &bearer,
        crate::RELEASE_METADATA_TIMEOUT,
        crate::RELEASE_METADATA_MAX_BYTES,
    )
    .await?;
    let mut manifest: Manifest =
        serde_json::from_slice(&body).with_context(|| format!("parsing {}", feed.manifest))?;
    anyhow::ensure!(
        parse_version(&manifest.version).is_some(),
        "{} names no version it can be compared by ({:?})",
        feed.manifest,
        manifest.version
    );
    anyhow::ensure!(!manifest.files.is_empty(), "{} lists no files", feed.manifest);
    for (file, meta) in &manifest.files {
        anyhow::ensure!(
            meta.sha256.as_deref().is_some_and(is_sha256),
            "{} has no SHA-256 for {file}",
            feed.manifest
        );
    }
    manifest.channel = Channel::Stable;
    Ok(manifest)
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// A small document from the feed, bounded in size and time as upstream's
/// metadata reads are.
async fn fetch_metadata(
    url: &str,
    bearer: &str,
    timeout: Duration,
    max_bytes: usize,
) -> anyhow::Result<Vec<u8>> {
    let read = async {
        let response = crate::http_client()?
            .get(url)
            .bearer_auth(bearer)
            .header(reqwest::header::CACHE_CONTROL, "no-cache")
            .send()
            .await
            .with_context(|| format!("fetching {url}"))?;
        let status = response.status();
        anyhow::ensure!(status.is_success(), "fetching {url}: HTTP {status}");
        anyhow::ensure!(
            response.content_length().is_none_or(|length| length <= max_bytes as u64),
            "release metadata exceeds {max_bytes} bytes"
        );
        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.context("reading release metadata")?;
            anyhow::ensure!(
                body.len().saturating_add(chunk.len()) <= max_bytes,
                "release metadata exceeds {max_bytes} bytes"
            );
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    };
    tokio::time::timeout(timeout, read)
        .await
        .with_context(|| format!("fetching {url} exceeded the metadata deadline"))?
}

/// A download from the feed this process follows: with the sign-in, and
/// only of a file the manifest has a checksum for. Without a feed, the
/// request as it was.
pub(crate) async fn authorize(
    request: reqwest::RequestBuilder,
    checksum: Option<&str>,
    file: &str,
) -> anyhow::Result<reqwest::RequestBuilder> {
    match feed() {
        Some(feed) => authorize_for(&feed, request, checksum, file).await,
        None => Ok(request),
    }
}

async fn authorize_for(
    feed: &Feed,
    request: reqwest::RequestBuilder,
    checksum: Option<&str>,
    file: &str,
) -> anyhow::Result<reqwest::RequestBuilder> {
    anyhow::ensure!(
        checksum.is_some_and(is_sha256),
        "{file} has no SHA-256 in Crew's release feed"
    );
    Ok(request.bearer_auth(token(feed).await?))
}

/// Before a staged app runs or replaces anything: that it's this app,
/// signed by this build's team and notarized. Nothing without a feed.
pub(crate) fn verify_staged(bundle: &Path) -> anyhow::Result<()> {
    let Some(feed) = feed() else { return Ok(()) };
    let team = SIGNING_TEAM.context(
        "This build of Crew has no signing team to check updates against, so it doesn't install them",
    )?;
    verify_distribution(&feed, bundle, team)
}

/// The designated requirement a Developer ID signature of `team` meets as
/// `identifier`: Apple's anchor, a Developer ID intermediate and leaf, the
/// team's organizational unit.
fn requirement(identifier: &str, team: &str) -> String {
    format!(
        "identifier \"{identifier}\" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"{team}\""
    )
}

fn valid_team(team: &str) -> bool {
    team.len() == 10 && team.bytes().all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

#[cfg(target_os = "macos")]
fn verify_distribution(feed: &Feed, bundle: &Path, team: &str) -> anyhow::Result<()> {
    use std::process::Command;
    anyhow::ensure!(valid_team(team), "this build's signing team {team:?} isn't a team id");
    let regular = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file());
    let engine = bundle.join("Contents/MacOS/zeron-engine");
    anyhow::ensure!(
        std::fs::symlink_metadata(bundle).is_ok_and(|meta| meta.file_type().is_dir())
            && regular(&bundle.join("Contents/Info.plist"))
            && regular(&bundle.join("Contents/MacOS/zeron"))
            && regular(&engine),
        "{} isn't a {} bundle",
        bundle.display(),
        feed.bundle
    );
    // The executable macOS launches is the one the bundle's signature covers.
    let plist = checked(
        Command::new("/usr/libexec/PlistBuddy")
            .args(["-c", "Print :CFBundleIdentifier", "-c", "Print :CFBundleExecutable"])
            .arg(bundle.join("Contents/Info.plist")),
    )?;
    let identity: Vec<String> =
        String::from_utf8_lossy(&plist.stdout).lines().map(str::to_owned).collect();
    anyhow::ensure!(
        identity == [feed.bundle_id, "zeron"],
        "the update's bundle is {identity:?}, not {} running zeron",
        feed.bundle_id
    );
    let verify = |path: &Path, identifier: &str| {
        checked(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--deep", "--strict", "--test-requirement"])
                .arg(format!("={}", requirement(identifier, team)))
                .arg(path),
        )
        .with_context(|| format!("{} isn't signed as {identifier} by team {team}", path.display()))
    };
    verify(bundle, feed.bundle_id)?;
    verify(&engine, &format!("{}.engine", feed.bundle_id))?;
    // Gatekeeper is part of macOS (no Xcode tools needed): notarized, and
    // allowed to run.
    checked(
        Command::new("/usr/sbin/spctl")
            .args(["--assess", "--type", "execute", "--ignore-cache", "--no-cache"])
            .arg(bundle),
    )
    .context("the update isn't notarized")?;
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn verify_distribution(_: &Feed, _: &Path, _: &str) -> anyhow::Result<()> {
    bail!("Crew's app updates are macOS app updates")
}

#[cfg(target_os = "macos")]
fn checked(command: &mut std::process::Command) -> anyhow::Result<std::process::Output> {
    let output = command
        .output()
        .with_context(|| format!("running {:?}", command.get_program()))?;
    if !output.status.success() {
        bail!(
            "{:?} failed ({}): {}",
            command.get_program(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FileMeta;

    fn feed_with(token: Option<&'static str>) -> Feed {
        Feed::canary(Arc::new(move || {
            Box::pin(async move { token.map(str::to_owned).context("signed out") })
        }))
    }

    /// One answer per request on a loopback port; what each request asked.
    async fn serve(answers: Vec<(u16, String)>) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for (status, body) in answers {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 8192];
                let read = socket.read(&mut request).await.unwrap();
                requests.push(String::from_utf8_lossy(&request[..read]).into_owned());
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
            requests
        });
        (origin, server)
    }

    fn manifest(files: &str) -> String {
        format!(r#"{{"version":"0.3.20-zgx.20261130.2","files":{files}}}"#)
    }

    #[tokio::test]
    async fn the_manifest_is_read_from_the_private_route_with_the_sign_in() {
        let sha = "a".repeat(64);
        let name = artifact(&feed_with(None), "0.3.20-zgx.20261130.2");
        let (origin, server) = serve(vec![(200, manifest(&format!(r#"{{"{name}":{{"sha256":"{sha}"}}}}"#)))]).await;
        let found = fetch_latest(&feed_with(Some("sc_rc_token")), &origin).await.unwrap();
        assert_eq!(found.version, "0.3.20-zgx.20261130.2");
        assert_eq!(found.channel, Channel::Stable);
        assert_eq!(found.files[&name], FileMeta { sha256: Some(sha) });
        let requests = server.await.unwrap();
        assert!(requests[0].starts_with("GET /api/releases/desktop-zgx-canary-manifest.json "), "{}", requests[0]);
        assert!(requests[0].to_ascii_lowercase().contains("authorization: bearer sc_rc_token"), "{}", requests[0]);
    }

    #[tokio::test]
    async fn without_a_sign_in_nothing_is_asked() {
        // The engine couldn't lend one: what it said, not a sign-in prompt.
        let (origin, server) = serve(vec![]).await;
        let error = fetch_latest(&feed_with(None), &origin).await.unwrap_err();
        let said = format!("{error:#}");
        assert!(said.contains("Couldn't borrow the engine's sign-in") && said.contains("signed out"), "{said}");
        // It lent an empty one: signed out.
        let empty = fetch_latest(&feed_with(Some(" ")), &origin).await.unwrap_err();
        assert!(format!("{empty:#}").contains("Sign in to Crew"), "{empty:#}");
        assert!(server.await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_manifest_without_checksums_or_a_comparable_version_is_refused() {
        for body in [
            manifest(r#"{"crew-zgx-canary-x.tar.gz":{}}"#),
            manifest(r#"{"crew-zgx-canary-x.tar.gz":{"sha256":"abc"}}"#),
            manifest("{}"),
            r#"{"version":"canary","files":{"a":{"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}}"#.to_owned(),
        ] {
            let (origin, _server) = serve(vec![(200, body.clone())]).await;
            assert!(fetch_latest(&feed_with(Some("t")), &origin).await.is_err(), "{body}");
        }
        let (origin, _server) = serve(vec![(401, String::new())]).await;
        let error = fetch_latest(&feed_with(Some("t")), &origin).await.unwrap_err();
        assert!(format!("{error:#}").contains("401"), "{error:#}");
    }

    /// Each flavour's feed is the packager's for it, and production's is
    /// apart from the canary's (another Edge, another bucket, another app).
    #[test]
    fn each_flavour_follows_its_own_feed() {
        let token: AccessTokenProvider = Arc::new(|| Box::pin(async { anyhow::Ok(String::new()) }));
        let production = Feed::of_flavor(Some("zgx-production"), token.clone());
        assert_eq!(
            (production.manifest, production.artifact_prefix, production.bundle, production.bundle_id),
            (PRODUCTION_MANIFEST, PRODUCTION_ARTIFACT_PREFIX, PRODUCTION_BUNDLE, PRODUCTION_BUNDLE_ID)
        );
        for flavor in [Some("zgx-canary"), Some("zgx-dev"), None] {
            assert_eq!(Feed::of_flavor(flavor, token.clone()).manifest, CANARY_MANIFEST, "{flavor:?}");
        }
        // The packager writes the same names for each.
        let script = include_str!("../../../scripts/crew/package-zgx-app");
        for (manifest, prefix, bundle, id) in [
            (CANARY_MANIFEST, CANARY_ARTIFACT_PREFIX, CANARY_BUNDLE, CANARY_BUNDLE_ID),
            (PRODUCTION_MANIFEST, PRODUCTION_ARTIFACT_PREFIX, PRODUCTION_BUNDLE, PRODUCTION_BUNDLE_ID),
        ] {
            assert!(script.contains(&format!("FEED_MANIFEST=\"{manifest}\"")), "{manifest}");
            assert!(script.contains(&format!("FEED_PREFIX=\"{prefix}\"")), "{prefix}");
            assert!(script.contains(&format!("APP_NAME=\"{}\"", bundle.trim_end_matches(".app"))), "{bundle}");
            assert!(script.contains(&format!("BUNDLE_ID=\"{id}\"")), "{id}");
        }
        // And the Edge's feed treats each manifest as the one that moves.
        let edge = include_str!("../../../edge/src/crew/release-feed.ts");
        for manifest in [CANARY_MANIFEST, PRODUCTION_MANIFEST] {
            let flavour = manifest.trim_start_matches("desktop").trim_end_matches("-manifest.json");
            assert!(edge.contains(flavour), "{manifest}");
        }
    }

    #[test]
    fn the_edge_must_be_an_exact_origin() {
        assert_eq!(
            release_base("https://crew-zgx-edge-staging.example.workers.dev/").unwrap(),
            "https://crew-zgx-edge-staging.example.workers.dev/api/releases"
        );
        assert_eq!(release_base("http://127.0.0.1:27961").unwrap(), "http://127.0.0.1:27961/api/releases");
        for refused in [
            "http://crew-zgx-edge-staging.example.workers.dev",
            "https://edge.example/releases",
            "https://user@edge.example",
            "https://edge.example/?next=x",
            "not a url",
        ] {
            assert!(release_base(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn the_app_tarball_and_versions_are_the_packager_s() {
        let feed = feed_with(None);
        let (_, arch) = crate::platform_key();
        assert_eq!(
            artifact(&feed, "0.3.20-zgx.20261130.1"),
            format!("crew-zgx-canary-0.3.20-zgx.20261130.1-macos-{arch}-app.tar.gz")
        );
        // A tag's date and its number: the next one, the next day's, and
        // upstream's next release are each newer; none is a beta.
        for (newer, older) in [
            ("0.3.20-zgx.20261130.2", "0.3.20-zgx.20261130.1"),
            ("0.3.20-zgx.20261130.10", "0.3.20-zgx.20261130.9"),
            ("0.3.20-zgx.20261201.1", "0.3.20-zgx.20261130.12"),
            ("0.3.21-zgx.20261201.1", "0.3.20-zgx.20261215.1"),
        ] {
            assert!(crate::version_newer(newer, older), "{newer} > {older}");
            assert!(!crate::version_newer(older, newer), "{older} < {newer}");
            assert_eq!(Channel::of_version(newer), Channel::Stable);
        }
    }

    #[tokio::test]
    async fn a_download_needs_a_checksum_and_carries_the_sign_in() {
        let feed = feed_with(Some("sc_rc_token"));
        let client = reqwest::Client::new();
        let request = authorize_for(&feed, client.get("https://edge.example/api/releases/x"), Some(&"b".repeat(64)), "x")
            .await
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(request.headers()[reqwest::header::AUTHORIZATION], "Bearer sc_rc_token");
        for checksum in [None, Some("short")] {
            assert!(authorize_for(&feed, client.get("https://edge.example/x"), checksum, "x").await.is_err());
        }
        assert!(
            authorize_for(&feed_with(None), client.get("https://edge.example/x"), Some(&"b".repeat(64)), "x")
                .await
                .is_err()
        );
    }

    #[test]
    fn the_requirement_pins_identifier_and_team() {
        let requirement = requirement("ai.ashler.crew.zgx-canary.engine", "ABCDE12345");
        assert!(requirement.starts_with("identifier \"ai.ashler.crew.zgx-canary.engine\" and anchor apple generic"));
        assert!(requirement.ends_with("certificate leaf[subject.OU] = \"ABCDE12345\""));
        assert!(valid_team("ABCDE12345"));
        for team in ["abcde12345", "ABCDE1234", "ABCDE12345\" or true", ""] {
            assert!(!valid_team(team), "{team}");
        }
    }

    /// Anything but a signed, notarized Crew zgx Canary is refused before it
    /// runs: here, a bundle with nothing in it.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_bundle_that_isn_t_the_app_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join(CANARY_BUNDLE);
        std::fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        let error = verify_distribution(&feed_with(None), &bundle, "ABCDE12345").unwrap_err();
        assert!(format!("{error:#}").contains("isn't a Crew zgx Canary.app bundle"), "{error:#}");
        for file in ["Contents/Info.plist", "Contents/MacOS/zeron", "Contents/MacOS/zeron-engine"] {
            std::fs::write(bundle.join(file), b"x").unwrap();
        }
        assert!(verify_distribution(&feed_with(None), &bundle, "ABCDE12345").is_err());
        assert!(verify_distribution(&feed_with(None), &bundle, "not a team").is_err());
    }

    /// A real canary passes, and the wrong team fails it:
    /// `CREW_ZGX_VERIFY_BUNDLE="/Applications/Crew zgx Canary.app" CREW_ZGX_VERIFY_TEAM=<team>
    /// cargo test -p zeron-update crew -- --ignored`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "needs a signed canary: CREW_ZGX_VERIFY_BUNDLE and CREW_ZGX_VERIFY_TEAM"]
    fn a_signed_notarized_canary_passes() {
        let bundle = std::path::PathBuf::from(std::env::var("CREW_ZGX_VERIFY_BUNDLE").unwrap());
        let team = std::env::var("CREW_ZGX_VERIFY_TEAM").unwrap();
        verify_distribution(&feed_with(None), &bundle, &team).unwrap();
        let other = if team == "ABCDE12345" { "ZYXWV98765" } else { "ABCDE12345" };
        assert!(verify_distribution(&feed_with(None), &bundle, other).is_err());
    }
}
