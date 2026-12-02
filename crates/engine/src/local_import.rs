//! One-time local→synced profile import.
//!
//! A device that worked locally (PR #30's `profiles/local`) and then signs in
//! gets its chats, spaces, journals, and command-ledger claims carried into
//! the synced profile — through the same write paths every live mutation
//! uses, so nothing here invents a second persistence or sync mechanism:
//!
//!  - chat docs land via `save_snapshot_with_cursor(chat_id, bytes, 0, CHAT2_DOC_EPOCH)`,
//!    which is exactly the "born chat2" shape: cursor 0 makes the first room
//!    join push the doc's full update log from VV zero (doc_host first-contact
//!    push), and epoch 2 keeps `DocHost::open` off the s2 discard-and-adopt
//!    branch that would drop the transcript.
//!  - registry rows go through `WorkspaceHost::import_chat_row` /
//!    `import_space_row` (live upserts: persisted, pushed, watched).
//!  - attachments are NOT copied or rewritten. Transcripts embed absolute
//!    paths under the local profile's uploads root, so that root becomes a
//!    read-only jail root of the synced profile — the exact mechanism the
//!    legacy-uploads adoption already uses (`EngineProfile::claim_legacy_uploads_root`).
//!    The marker file re-arms the root on every later synced boot.
//!
//! Idempotence is structural: a chat/space whose row already exists in the
//! target is skipped, so re-running after a partial import (or after new
//! local work from a later signed-out stretch) imports only what's missing.
//!
//! **Crew** (docs/crew/zgx-upgrade-plan.md): [`LocalImporter::for_crew`] runs
//! the same import from a copy of a Crew 0.2 profile on this Mac, which
//! `scripts/crew/import-crew-profile.mjs snapshot` makes under
//! `{data_dir}/imports/`
//! (Crew's own folder is only read). There:
//!  - Crew ran as another device. Its chats and projects become this
//!    device's, and a project this device already has (the same folder) is
//!    used instead of a second one. Their device-scoped stamps (checkout ids,
//!    the last git check) are left for this device to make again.
//!  - Other hosts' chats (devboxes, Scaffold sandboxes) come along as history
//!    when the copy holds their transcript, with the projects they name.
//!    Their hosts aren't on this Edge, so they don't run here.
//!  - A chat whose project isn't carried has none: this device's orphan
//!    sweep deletes its own chats whose project is missing.
//!  - Each chat's subagent transcripts (`{chat}--sub--…`) come along with it.
//!  - Journals stay behind: Crew's events aren't this build's, and boot
//!    recovery takes a journal that doesn't end in a `Done` it reads for a
//!    run that died. So a command's full output isn't kept; its tail is, in
//!    the transcript.
//!  - Transcripts name uploads under Crew's folder; those paths read from the
//!    copy's `uploads/` ([`Uploads::add_read_only_alias`]), again on every
//!    boot from the marker ([`marker_crew_uploads`]).
//!  - A copy may be of a devbox's Crew, imported by that devbox's own zgx
//!    engine (docs/crew/crew-devboxes.md). Its chats came over earlier as
//!    history, with the Mac's copy: they and their projects move here, onto
//!    the engine that now runs them, even when their transcripts are current.
//!  - [`CrewSelection`]: an import may concern only the chats made before a
//!    time, and only unarchived ones (the owner's rule for the move to zgx).
//!  - A later copy refreshes what an earlier one brought (Crew kept being
//!    used meanwhile): a chat already here takes the messages Crew has and
//!    it lacks, as a Loro delta in its chat outbox (`enqueue_chat_update`,
//!    under an id stable per copy), which the doc host applies on open and
//!    pushes to the room as it syncs it; its row takes Crew's, keeping what
//!    this device made of it. A chat open here is left for another run: its
//!    store is its handle's to write.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use zeron_doc::RegistryDoc;
use zeron_proto::{Chat, Space};
use zeron_sync::DocsStore;

use crate::EngineError;
use crate::chat2_host::CHAT2_DOC_EPOCH;
use crate::doc_host::DocHost;
use crate::run_journal::journal_paths;
use crate::uploads::Uploads;
use crate::workspace_host::WorkspaceHost;

/// Where copies made for an import live: `{data_dir}/imports/<name>/`.
pub const IMPORTS_DIR: &str = "imports";

/// Beside a Crew profile copy's `docs.sqlite3`: its [`CrewSource`].
pub const CREW_SOURCE_FILE: &str = "crew-source.json";

/// Where a Crew profile copy came from (`crew-source.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewSource {
    /// The device Crew ran as on this Mac.
    pub device_id: String,
    /// The uploads folder Crew's transcripts name by absolute path.
    pub uploads_root: PathBuf,
}

/// Which of a Crew copy's chats an import concerns: all by default; with a
/// cutoff, only those made before it; with `skip_archived`, only unarchived
/// ones. Chats outside it are neither brought nor refreshed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CrewSelection {
    pub created_before: Option<chrono::DateTime<chrono::Utc>>,
    pub skip_archived: bool,
}

impl CrewSelection {
    fn takes(&self, chat: &Chat) -> bool {
        !(self.skip_archived && chat.archived) && self.created_before.is_none_or(|cutoff| chat.created_at < cutoff)
    }
}

/// What an import reads.
#[derive(Debug, Clone)]
enum Source {
    /// This data dir's local profile (`profiles/local`), from this device.
    Local,
    /// A Crew profile copy at `root`, of the chats `selection` takes.
    Crew { root: PathBuf, crew: CrewSource, selection: CrewSelection },
}

/// Marker recording completed imports, at `{data_dir}/local-import.json`.
/// One entry per target (org, user): the same device may sign into several
/// accounts, and each gets its own one-time import.
const MARKER_FILE: &str = "local-import.json";

/// Serializes every marker read-modify-write in this process. Two runtimes in
/// one process (a swap mid-flight, tests) must not lose an account's entry to
/// a racing update; cross-process exclusion is the data-dir `InstanceLock`'s job.
fn marker_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Marker {
    #[serde(default)]
    imports: Vec<MarkerEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MarkerEntry {
    org_id: String,
    user_id: String,
    imported_at_ms: i64,
    imported_chats: usize,
    imported_spaces: usize,
    /// A Crew import: the copy it read. Absent for the local profile's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    crew_copy: Option<PathBuf>,
    /// A Crew import: the uploads folder its transcripts name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    crew_uploads_root: Option<PathBuf>,
}

impl MarkerEntry {
    /// The entry of `(org, user)`'s import from `copy` (`None`: the local
    /// profile's).
    fn is_for(&self, org_id: &str, user_id: &str, copy: Option<&Path>) -> bool {
        self.org_id == org_id && self.user_id == user_id && self.crew_copy.as_deref() == copy
    }
}

/// What the wizard needs to offer (or silently skip) the import step.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalImportStatus {
    /// Chats in the local profile with no row in this synced workspace yet.
    pub available_chats: usize,
    /// Spaces in the local profile with no row in this synced workspace yet.
    pub available_spaces: usize,
    /// A completed import for this (org, user) is already on record.
    pub imported_before: bool,
}

/// Per-item progress for the wizard's progress step.
/// NB: `rename_all` renames the *variants* (the `kind` tag); struct-variant
/// *fields* need `rename_all_fields` — without it the wire shape silently
/// ships snake_case counters (caught by `import_events_serialize_camel_case`).
#[derive(Debug, Serialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum ImportEvent {
    /// Emitted once, before any copying.
    Start { chats: usize, spaces: usize },
    /// One imported chat (docs + journal + row).
    Chat {
        index: usize,
        total: usize,
        chat_id: String,
        title: Option<String>,
    },
    /// Terminal summary — also the RPC's final stream item.
    Summary {
        imported_chats: usize,
        imported_spaces: usize,
        skipped_chats: usize,
        skipped_spaces: usize,
        journals_copied: usize,
        ledger_rows_merged: usize,
        /// Crew: chats already here that took newer messages from the copy.
        refreshed_chats: usize,
        /// Crew: chats with newer messages left for another run, being open
        /// here.
        refresh_deferred: usize,
        errors: Vec<String>,
    },
}

/// The import service a synced runtime carries (`EngineCore::assemble` builds
/// one when the profile is account-scoped and a local profile exists on disk).
#[derive(Clone)]
pub struct LocalImporter {
    inner: Arc<ImporterInner>,
}

#[derive(Clone)]
struct ImporterInner {
    data_dir: PathBuf,
    device_id: String,
    org_id: String,
    user_id: String,
    target_store: Arc<DocsStore>,
    target_journals: PathBuf,
    workspace: WorkspaceHost,
    uploads: Uploads,
    /// Whether this data dir's local profile may be imported. Crew: a
    /// Scaffold profile imports nothing implicitly, only a Crew copy asked
    /// for by name.
    local_profile: bool,
    source: Source,
    /// Which chats are open here (a Crew refresh leaves those).
    doc_host: Option<DocHost>,
}

impl LocalImporter {
    #[allow(clippy::too_many_arguments)] // engine assembly seam, not a public API
    pub fn new(
        data_dir: &Path,
        device_id: &str,
        org_id: &str,
        user_id: &str,
        target_store: Arc<DocsStore>,
        target_journals: PathBuf,
        workspace: WorkspaceHost,
        uploads: Uploads,
        local_profile: bool,
    ) -> Self {
        Self {
            inner: Arc::new(ImporterInner {
                data_dir: data_dir.to_path_buf(),
                device_id: device_id.to_string(),
                org_id: org_id.to_string(),
                user_id: user_id.to_string(),
                target_store,
                target_journals,
                workspace,
                uploads,
                local_profile,
                source: Source::Local,
                doc_host: None,
            }),
        }
    }

    /// The doc host whose open chats a Crew refresh leaves alone.
    pub fn with_doc_host(self, doc_host: DocHost) -> Self {
        let mut inner = (*self.inner).clone();
        inner.doc_host = Some(doc_host);
        Self { inner: Arc::new(inner) }
    }

    /// Whether this runtime imports its data dir's local profile (the
    /// `LocalImportStatus` / `ImportLocalWorkspace` pair).
    pub fn imports_local_profile(&self) -> bool {
        self.inner.local_profile
    }

    /// The same import, from the Crew profile copy at `root` (a folder under
    /// `{data_dir}/imports/` with a `docs.sqlite3` and [`CREW_SOURCE_FILE`]).
    pub fn for_crew(&self, root: &Path) -> Result<Self, EngineError> {
        let refuse = |why: String| EngineError::Other(format!("Crew profile copy {}: {why}", root.display()));
        let imports = self.inner.data_dir.join(IMPORTS_DIR);
        let imports = std::fs::canonicalize(&imports).unwrap_or(imports);
        let canonical = std::fs::canonicalize(root).map_err(|err| refuse(err.to_string()))?;
        if canonical.parent() != Some(imports.as_path()) {
            return Err(refuse(format!("must be a folder in {}", imports.display())));
        }
        if !canonical.join("docs.sqlite3").is_file() {
            return Err(refuse("has no docs.sqlite3".into()));
        }
        let raw = std::fs::read(canonical.join(CREW_SOURCE_FILE))
            .map_err(|err| refuse(format!("{CREW_SOURCE_FILE}: {err}")))?;
        let crew: CrewSource =
            serde_json::from_slice(&raw).map_err(|err| refuse(format!("{CREW_SOURCE_FILE}: {err}")))?;
        if crew.device_id.trim().is_empty() || !crew.uploads_root.is_absolute() {
            return Err(refuse(format!("{CREW_SOURCE_FILE} needs a deviceId and an absolute uploadsRoot")));
        }
        if crew.device_id == self.inner.device_id {
            return Err(refuse("it is this device's own".into()));
        }
        let mut inner = (*self.inner).clone();
        inner.source = Source::Crew { root: canonical, crew, selection: CrewSelection::default() };
        Ok(Self { inner: Arc::new(inner) })
    }

    /// The same Crew import, of only the chats `selection` takes.
    pub fn selecting(&self, selection: CrewSelection) -> Self {
        let mut inner = (*self.inner).clone();
        if let Source::Crew { selection: current, .. } = &mut inner.source {
            *current = selection;
        }
        Self { inner: Arc::new(inner) }
    }

    fn source_root(&self) -> PathBuf {
        match &self.inner.source {
            Source::Local => self.inner.data_dir.join("profiles").join("local"),
            Source::Crew { root, .. } => root.clone(),
        }
    }

    fn source_uploads(&self) -> PathBuf {
        self.source_root().join("uploads")
    }

    /// The Crew copy this import reads (`None`: the local profile).
    fn crew_copy(&self) -> Option<&Path> {
        match &self.inner.source {
            Source::Local => None,
            Source::Crew { root, .. } => Some(root),
        }
    }

    fn marker_path(&self) -> PathBuf {
        self.inner.data_dir.join(MARKER_FILE)
    }

    /// Load the marker under [`marker_lock`]. A file that exists but does not
    /// parse is moved aside to `local-import.json.corrupt` — its grants were
    /// already unreadable (boot's [`marker_grants_read_root`] parses the same
    /// file), and keeping the bytes as evidence beats silently clobbering them
    /// on the next write.
    fn load_marker_locked(&self) -> Marker {
        let path = self.marker_path();
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(_) => return Marker::default(),
        };
        match serde_json::from_str(&raw) {
            Ok(marker) => marker,
            Err(err) => {
                let aside = path.with_extension("json.corrupt");
                tracing::warn!(error = %err, aside = %aside.display(),
                    "local-import marker is corrupt; moving it aside");
                if let Err(err) = std::fs::rename(&path, &aside) {
                    tracing::warn!(error = %err, "corrupt marker aside failed");
                }
                Marker::default()
            }
        }
    }

    fn imported_before(&self) -> bool {
        let _guard = marker_lock();
        self.load_marker_locked()
            .imports
            .iter()
            .any(|e| e.is_for(&self.inner.org_id, &self.inner.user_id, self.crew_copy()))
    }

    /// Record a completed import and re-arm the read-only uploads root for
    /// future boots (`EngineCore::assemble` consults [`marker_grants_read_root`]).
    ///
    /// The read-modify-write is serialized process-wide (cross-process is
    /// already excluded by the data-dir `InstanceLock`) and published
    /// atomically — write + fsync a sibling temp file, then rename over the
    /// marker — so a crash or short write can never truncate the file and
    /// erase other accounts' grants. Failures propagate to the caller and end
    /// up in the import summary.
    fn record_import(&self, chats: usize, spaces: usize) -> Result<(), EngineError> {
        let _guard = marker_lock();
        let mut marker = self.load_marker_locked();
        let copy = self.crew_copy();
        marker
            .imports
            .retain(|e| !e.is_for(&self.inner.org_id, &self.inner.user_id, copy));
        marker.imports.push(MarkerEntry {
            org_id: self.inner.org_id.clone(),
            user_id: self.inner.user_id.clone(),
            imported_at_ms: crate::now_ms(),
            imported_chats: chats,
            imported_spaces: spaces,
            crew_copy: copy.map(Path::to_path_buf),
            crew_uploads_root: match &self.inner.source {
                Source::Local => None,
                Source::Crew { crew, .. } => Some(crew.uploads_root.clone()),
            },
        });
        let bytes = serde_json::to_vec_pretty(&marker)
            .map_err(|err| EngineError::Other(format!("marker serialize: {err}")))?;
        let path = self.marker_path();
        let tmp = path.with_extension("json.tmp");
        let publish = || -> std::io::Result<()> {
            {
                use std::io::Write;
                let mut file = std::fs::File::create(&tmp)?;
                file.write_all(&bytes)?;
                file.sync_all()?;
            }
            std::fs::rename(&tmp, &path)
        };
        publish().map_err(|err| {
            let _ = std::fs::remove_file(&tmp);
            EngineError::Other(format!("marker write: {err}"))
        })
    }

    /// Open the local profile's stores read-only-ish. `None` when the device
    /// never ran a local profile (nothing to import).
    fn open_source(&self) -> Result<Option<(DocsStore, RegistryDoc)>, EngineError> {
        let root = self.source_root();
        if !root.join("docs.sqlite3").is_file() {
            return Ok(None);
        }
        let store = DocsStore::open(&root)?;
        let Some(registry) =
            crate::workspace_host::load_registry(&store, &self.inner.device_id)?
        else {
            return Ok(None); // store exists but no registry replica — nothing rowed
        };
        Ok(Some((store, registry)))
    }

    /// What's importable right now (target-dedup applied).
    pub fn status(&self) -> Result<LocalImportStatus, EngineError> {
        let imported_before = self.imported_before();
        let Some((store, registry)) = self.open_source()? else {
            return Ok(LocalImportStatus {
                available_chats: 0,
                available_spaces: 0,
                imported_before,
            });
        };
        let plan = self.plan(&store, &registry)?;
        Ok(LocalImportStatus {
            available_chats: plan.chats.len(),
            available_spaces: plan.spaces.len(),
            imported_before,
        })
    }

    /// The rows a run writes, as it writes them, decided before it writes
    /// any: everything the target lacks from a local profile; from a Crew
    /// copy, what the module's notes say.
    fn plan(&self, source: &DocsStore, registry: &RegistryDoc) -> Result<Plan, EngineError> {
        let spaces = registry.read_spaces()?;
        let chats = registry.read_chats()?;
        let (total_chats, total_spaces) = (chats.len(), spaces.len());
        let have_chat = |id: &str| matches!(self.inner.workspace.chat(id), Ok(Some(_)));
        let have_space = |id: &str| matches!(self.inner.workspace.space(id), Ok(Some(_)));
        let Source::Crew { crew, selection, .. } = &self.inner.source else {
            let chats: Vec<Chat> = chats.into_iter().filter(|chat| !have_chat(&chat.id)).collect();
            let spaces: Vec<Space> = spaces.into_iter().filter(|space| !have_space(&space.id)).collect();
            return Ok(Plan {
                skipped_chats: total_chats - chats.len(),
                skipped_spaces: total_spaces - spaces.len(),
                chats,
                spaces,
                refresh: Vec::new(),
            });
        };
        let chats: Vec<Chat> = chats.into_iter().filter(|chat| selection.takes(chat)).collect();
        let here = self.inner.device_id.as_str();
        // Crew's projects on this Mac that this device already has (by
        // folder): their id here.
        let mine: HashMap<String, String> = self
            .inner
            .workspace
            .read_spaces()?
            .into_iter()
            .filter(|space| space.device_id == here)
            .map(|space| (space.path, space.id))
            .collect();
        let same_project: HashMap<String, String> = spaces
            .iter()
            .filter(|space| space.device_id == crew.device_id)
            .filter_map(|space| Some((space.id.clone(), mine.get(&space.path)?.clone())))
            .collect();

        let mut taken_chats = Vec::new();
        // Chats an earlier copy brought: a refresh's (the module's notes).
        let mut refresh = Vec::new();
        for mut chat in chats {
            let here_already = have_chat(&chat.id);
            if chat.device_id == crew.device_id {
                chat.device_id = here.to_string();
                chat.checkout_id = None;
            } else if !source.has_snapshot(&chat.id)? {
                continue; // another host's chat, and its transcript isn't in the copy
            }
            if let Some(id) = chat.space_id.as_deref().and_then(|id| same_project.get(id)) {
                chat.space_id = Some(id.clone());
            }
            if here_already {
                refresh.push(chat);
            } else {
                taken_chats.push(chat);
            }
        }
        let named: HashSet<String> = taken_chats.iter().filter_map(|chat| chat.space_id.clone()).collect();
        let mut taken_spaces = Vec::new();
        for mut space in spaces {
            if same_project.contains_key(&space.id) {
                continue;
            }
            if have_space(&space.id) {
                // Here already, as another host's: its own host's copy moves it.
                let elsewhere = self.inner.workspace.space(&space.id)?.is_some_and(|current| current.device_id != here);
                if space.device_id != crew.device_id || !elsewhere {
                    continue;
                }
            }
            if space.device_id == crew.device_id {
                space.device_id = here.to_string();
                space.checkout_id = None;
                space.git_checked_at = None;
                if space.repository_id.as_deref().is_some_and(|id| id.starts_with("local:")) {
                    space.repository_id = None;
                }
            } else if !named.contains(&space.id) {
                continue;
            }
            taken_spaces.push(space);
        }
        // A chat keeps a project that's here after the import, else has none.
        let known: HashSet<&str> = taken_spaces
            .iter()
            .map(|space| space.id.as_str())
            .chain(mine.values().map(String::as_str))
            .collect();
        for chat in &mut taken_chats {
            if chat.space_id.as_deref().is_some_and(|id| !known.contains(id) && !have_space(id)) {
                chat.space_id = None;
            }
        }
        Ok(Plan {
            skipped_chats: total_chats - taken_chats.len(),
            skipped_spaces: total_spaces - taken_spaces.len(),
            chats: taken_chats,
            spaces: taken_spaces,
            refresh,
        })
    }

    /// Run the import, emitting [`ImportEvent`]s (the last is always
    /// `Summary`). Blocking (sqlite + fs) — callers run it off the async path.
    pub fn run(&self, mut emit: impl FnMut(ImportEvent)) -> Result<(), EngineError> {
        let Some((source_store, registry)) = self.open_source()? else {
            emit(ImportEvent::Start {
                chats: 0,
                spaces: 0,
            });
            emit(ImportEvent::Summary {
                imported_chats: 0,
                imported_spaces: 0,
                skipped_chats: 0,
                skipped_spaces: 0,
                journals_copied: 0,
                ledger_rows_merged: 0,
                refreshed_chats: 0,
                refresh_deferred: 0,
                errors: Vec::new(),
            });
            return Ok(());
        };

        let mut errors: Vec<String> = Vec::new();

        // Spaces first: chats reference `space_id`, and viewers resolve the
        // reference as soon as the chat row lands.
        let Plan {
            spaces: pending_spaces,
            chats: pending_chats,
            skipped_chats,
            skipped_spaces,
            refresh,
        } = self.plan(&source_store, &registry)?;

        emit(ImportEvent::Start {
            chats: pending_chats.len(),
            spaces: pending_spaces.len(),
        });

        let mut imported_spaces = 0;
        for space in &pending_spaces {
            match self.inner.workspace.import_space_row(space) {
                Ok(()) => imported_spaces += 1,
                Err(err) => errors.push(format!("space {}: {err}", space.id)),
            }
        }

        let source_journals = self.source_root().join("journals");
        let total = pending_chats.len();
        let mut imported_chats = 0;
        let mut journals_copied = 0;
        for (index, chat) in pending_chats.iter().enumerate() {
            emit(ImportEvent::Chat {
                index,
                total,
                chat_id: chat.id.clone(),
                title: chat.title.clone(),
            });
            match self.import_chat(&source_store, chat, &source_journals) {
                Ok(journal) => {
                    imported_chats += 1;
                    if journal {
                        journals_copied += 1;
                    }
                }
                Err(err) => errors.push(format!("chat {}: {err}", chat.id)),
            }
        }

        // Crew: chats an earlier copy brought take what Crew added since.
        let (mut refreshed_chats, mut refresh_deferred) = (0, 0);
        if let Source::Crew { root, .. } = &self.inner.source {
            let copy = root
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            for chat in &refresh {
                match self.refresh_chat(&source_store, chat, &copy) {
                    Ok(Refreshed::Updated) => refreshed_chats += 1,
                    Ok(Refreshed::Open) => refresh_deferred += 1,
                    Ok(Refreshed::Current) => {}
                    Err(err) => errors.push(format!("refresh {}: {err}", chat.id)),
                }
            }
        }

        // Merge the source's command ledger so imported pending commands can
        // never re-execute under this profile (mark-before-execute carries over).
        let ledger_rows_merged = source_store
            .processed_commands()
            .and_then(|rows| self.inner.target_store.import_processed_commands(&rows))
            .unwrap_or_else(|err| {
                errors.push(format!("command ledger: {err}"));
                0
            });

        // Transcripts embed absolute paths under the local uploads root; jail
        // it read-only now (and on future boots, via the marker). A marker
        // that fails to persist means imported attachments stop resolving
        // after a restart — that is a real failure, not a footnote. (Crew's
        // name Crew's own folder, which reads from the copy's.)
        if self.source_uploads().is_dir() {
            match &self.inner.source {
                Source::Local => self.inner.uploads.add_read_only_root(&self.source_uploads()),
                Source::Crew { crew, .. } => self
                    .inner
                    .uploads
                    .add_read_only_alias(&crew.uploads_root, &self.source_uploads()),
            }
        }
        if let Err(err) = self.record_import(imported_chats, imported_spaces) {
            errors.push(format!("import marker: {err}"));
        }

        emit(ImportEvent::Summary {
            imported_chats,
            imported_spaces,
            skipped_chats,
            skipped_spaces,
            journals_copied,
            ledger_rows_merged,
            refreshed_chats,
            refresh_deferred,
            errors,
        });
        Ok(())
    }

    /// Copy one chat: doc snapshot (born-chat2 shape), journal files, row.
    /// Returns whether a journal file was copied.
    fn import_chat(
        &self,
        source_store: &DocsStore,
        chat: &zeron_proto::Chat,
        source_journals: &Path,
    ) -> Result<bool, EngineError> {
        // Doc bytes may be absent (a chat row created but never opened) — the
        // row alone is still worth carrying; a doc materializes on first open.
        self.import_doc(source_store, &chat.id)?;
        if matches!(self.inner.source, Source::Crew { .. }) {
            // Its subagents' transcripts, which its own names; no journal
            // (the module's notes).
            for doc_id in source_store.subagent_doc_ids(&chat.id)? {
                self.import_doc(source_store, &doc_id)?;
            }
            let mut row = chat.clone();
            row.room_gen = Some(CHAT2_DOC_EPOCH);
            self.inner.workspace.import_chat_row(&row)?;
            return Ok(false);
        }

        let mut copied = false;
        let (src_journal, src_resume) = journal_paths(source_journals, &chat.id);
        let (dst_journal, dst_resume) = journal_paths(&self.inner.target_journals, &chat.id);
        if src_journal.is_file() && !dst_journal.exists() {
            std::fs::create_dir_all(&self.inner.target_journals)?;
            std::fs::copy(&src_journal, &dst_journal)?;
            copied = true;
        }
        if src_resume.is_file() && !dst_resume.exists() {
            std::fs::create_dir_all(&self.inner.target_journals)?;
            std::fs::copy(&src_resume, &dst_resume)?;
        }

        // Row last: once it appears in watchers the chat is clickable, and by
        // then its doc + journal are already in place. Chat2 lineage is
        // explicit so `DocHost::open` never routes the import down the legacy
        // s2 adopt branch.
        let mut row = chat.clone();
        row.room_gen = Some(CHAT2_DOC_EPOCH);
        self.inner.workspace.import_chat_row(&row)?;
        Ok(copied)
    }

    /// Crew: bring a chat an earlier copy brought up to this copy's (the
    /// module's notes). The messages Crew has and it lacks go into its chat
    /// outbox as one Loro delta, under an id stable per copy (a run again
    /// adds nothing), for the doc host to apply on open and push as it syncs
    /// the chat; its subagents' new transcripts come along; and its row
    /// becomes Crew's, keeping its project and checkout here and the later
    /// of each time.
    fn refresh_chat(
        &self,
        source_store: &DocsStore,
        chat: &Chat,
        copy: &str,
    ) -> Result<Refreshed, EngineError> {
        let current = self.inner.workspace.chat(&chat.id)?;
        // Here as another host's history (a peer's copy brought it), and its
        // own host's copy brings it now: it moves here, with its project.
        // Nothing else ever moves: another host's chat keeps the host this
        // workspace knows it by (a peer's import may have moved it there).
        let here = self.inner.device_id.as_str();
        let moves = chat.device_id == here && current.as_ref().is_some_and(|row| row.device_id != here);
        let mut news = false;
        if let Some(bytes) = source_store.load_snapshot(&chat.id)? {
            let failed = |what: &str, err: String| EngineError::Other(format!("{what}: {err}"));
            let theirs = loro::LoroDoc::new();
            theirs
                .import(&bytes)
                .map_err(|err| failed("Crew's transcript", err.to_string()))?;
            let ours = loro::LoroDoc::new();
            if let Some(bytes) = self.inner.target_store.load_snapshot(&chat.id)? {
                ours.import(&bytes)
                    .map_err(|err| failed("this device's transcript", err.to_string()))?;
            }
            // (What an earlier refresh queued counts as had.)
            for (_, update) in self.inner.target_store.pending_chat_updates(&chat.id)? {
                let _ = ours.import(&update);
            }
            let had = ours.oplog_vv();
            if !had.includes_vv(&theirs.oplog_vv()) {
                if self
                    .inner
                    .doc_host
                    .as_ref()
                    .is_some_and(|host| host.is_open(&chat.id))
                {
                    return Ok(Refreshed::Open);
                }
                let delta = theirs
                    .export(loro::ExportMode::updates(&had))
                    .map_err(|err| failed("Crew's new messages", err.to_string()))?;
                self.inner.target_store.enqueue_chat_update(
                    &chat.id,
                    &format!("crew-refresh:{copy}:{}", chat.id),
                    &delta,
                )?;
                for doc_id in source_store.subagent_doc_ids(&chat.id)? {
                    self.import_doc(source_store, &doc_id)?;
                }
                news = true;
            }
        }
        if !news && !moves {
            return Ok(Refreshed::Current);
        }
        let mut row = chat.clone();
        row.room_gen = Some(CHAT2_DOC_EPOCH);
        if let Some(current) = current {
            // (A chat that moves takes the project the plan gave it.)
            if !moves {
                row.device_id = current.device_id.clone();
                row.space_id = current.space_id.clone();
                row.checkout_id = current.checkout_id.clone();
            }
            row.last_message_at = row.last_message_at.max(current.last_message_at);
            row.last_seen_at = row.last_seen_at.max(current.last_seen_at);
        }
        self.inner.workspace.import_chat_row(&row)?;
        Ok(Refreshed::Updated)
    }

    /// Copy one doc's snapshot into the target in born-chat2 shape, unless
    /// the target has it already.
    fn import_doc(&self, source_store: &DocsStore, doc_id: &str) -> Result<(), EngineError> {
        if let Some(bytes) = source_store.load_snapshot(doc_id)?
            && !self.inner.target_store.has_snapshot(doc_id)?
        {
            self.inner
                .target_store
                .save_snapshot_with_cursor(doc_id, &bytes, 0, CHAT2_DOC_EPOCH)?;
        }
        Ok(())
    }
}

/// The rows a run writes ([`LocalImporter::plan`]).
struct Plan {
    spaces: Vec<Space>,
    chats: Vec<Chat>,
    skipped_chats: usize,
    skipped_spaces: usize,
    /// Crew: chats already here, as the copy has them, for a refresh.
    refresh: Vec<Chat>,
}

/// What a Crew refresh did with a chat already here.
enum Refreshed {
    /// It took the copy's newer messages (and row).
    Updated,
    /// It has everything the copy has.
    Current,
    /// It's open here: left for another run.
    Open,
}

#[cfg(test)]
mod tests {
    use super::ImportEvent;

    #[test]
    fn import_events_serialize_camel_case() {
        let summary = serde_json::to_value(ImportEvent::Summary {
            imported_chats: 2,
            imported_spaces: 1,
            skipped_chats: 0,
            skipped_spaces: 0,
            journals_copied: 2,
            ledger_rows_merged: 3,
            refreshed_chats: 0,
            refresh_deferred: 0,
            errors: Vec::new(),
        })
        .expect("serialize");
        assert_eq!(summary["kind"], "summary");
        assert_eq!(
            summary["importedChats"], 2,
            "fields must be camelCase: {summary}"
        );
        let chat = serde_json::to_value(ImportEvent::Chat {
            index: 0,
            total: 2,
            chat_id: "c1".into(),
            title: None,
        })
        .expect("serialize");
        assert_eq!(chat["chatId"], "c1", "fields must be camelCase: {chat}");
    }
}

/// Whether a recorded import grants the synced profile `(org, user)` the local
/// profile's uploads root as a read-only jail root. `EngineCore::assemble`
/// calls this on every account-scoped boot.
pub fn marker_grants_read_root(data_dir: &Path, org_id: &str, user_id: &str) -> Option<PathBuf> {
    let marker: Marker = std::fs::read_to_string(data_dir.join(MARKER_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())?;
    let hit = marker
        .imports
        .iter()
        .any(|e| e.is_for(org_id, user_id, None));
    let uploads = data_dir.join("profiles").join("local").join("uploads");
    (hit && uploads.is_dir()).then_some(uploads)
}

/// The uploads aliases recorded Crew imports grant the synced profile
/// `(org, user)`: the folder their transcripts name, and their copy's
/// `uploads/` it reads from ([`Uploads::add_read_only_alias`]).
/// `EngineCore::assemble` calls this on every account-scoped boot.
pub fn marker_crew_uploads(data_dir: &Path, org_id: &str, user_id: &str) -> Vec<(PathBuf, PathBuf)> {
    let Some(marker) = std::fs::read_to_string(data_dir.join(MARKER_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str::<Marker>(&raw).ok())
    else {
        return Vec::new();
    };
    marker
        .imports
        .into_iter()
        .filter(|e| e.org_id == org_id && e.user_id == user_id)
        .filter_map(|e| {
            let served = e.crew_copy?.join("uploads");
            served.is_dir().then_some((e.crew_uploads_root?, served))
        })
        .collect()
}
