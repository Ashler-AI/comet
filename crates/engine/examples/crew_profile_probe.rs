//! Read-only probe of a Crew 0.2 profile snapshot (a copy, never the
//! original): can this build read every registry row and chat doc a Crew
//! import would carry? Prints counts and failures, not content.
//!
//!   cargo run -p zeron-engine --example crew_profile_probe -- <snapshot dir> <crew device id> [sessions.json]
//!
//! `<snapshot dir>` holds a `docs.sqlite3` copied from a Crew profile (it is
//! migrated in place, so never point this at a live store).
use std::collections::BTreeMap;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt().with_max_level(tracing::Level::WARN).with_writer(std::io::stderr).init();
    let mut args = std::env::args().skip(1);
    let dir = std::path::PathBuf::from(args.next().ok_or("snapshot dir")?);
    let crew_device = args.next().ok_or("crew device id")?;
    let sessions_out = args.next();

    let store = zeron_sync::DocsStore::open(&dir)?;
    let (base, chain, tail) = store.load_row_deltas(zeron_doc::REGISTRY_DOC_ID)?.ok_or("no registry")?;
    let (registry, clean) = zeron_doc::RegistryDoc::from_saved(&base, &chain, &tail, "crew-probe")?;
    println!("registry: {} bytes, clean={clean}", base.len());

    let devices = registry.read_devices()?;
    let names: BTreeMap<String, String> =
        devices.iter().map(|d| (d.id.clone(), d.name.clone())).collect();
    let spaces = registry.read_spaces()?;
    let chats = registry.read_chats()?;
    println!("devices={} spaces={} chats={}", devices.len(), spaces.len(), chats.len());

    let mut by_device: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
    let mut by_harness: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_session_harness: BTreeMap<String, usize> = BTreeMap::new();
    let mut sessions = Vec::new();
    let (mut with_doc, mut doc_failures, mut children, mut archived, mut no_space) = (0, 0, 0, 0, 0);
    let space_ids: std::collections::HashSet<&str> = spaces.iter().map(|s| s.id.as_str()).collect();
    for chat in &chats {
        let label = if chat.device_id == crew_device {
            "this Mac (Crew)".to_string()
        } else {
            format!("{} {}", &chat.device_id[..chat.device_id.len().min(12)], names.get(&chat.device_id).map(String::as_str).unwrap_or("?"))
        };
        let slot = by_device.entry(label).or_default();
        slot.0 += 1;
        if chat.archived {
            archived += 1;
            slot.2 += 1;
        }
        if chat.parent_chat_id.is_some() {
            children += 1;
        }
        if !chat.space_id.as_deref().is_some_and(|id| space_ids.contains(id)) {
            no_space += 1;
        }
        *by_harness.entry(chat.config.as_ref().map(|c| c.harness.as_str().to_string()).unwrap_or_else(|| "-".into())).or_default() += 1;
        if let Some(bytes) = store.load_snapshot(&chat.id)? {
            with_doc += 1;
            slot.1 += 1;
            let doc = loro::LoroDoc::new();
            let read = doc
                .import(&bytes)
                .map_err(|e| e.to_string())
                .and_then(|_| zeron_doc::SessionDoc::from_doc(doc).read_entries().map_err(|e| e.to_string()));
            if let Err(err) = read {
                doc_failures += 1;
                eprintln!("doc {}: {err}", chat.id);
            }
        }
        if chat.device_id == crew_device
            && let Some(id) = chat.harness_session_id.as_deref().filter(|id| !id.is_empty())
        {
            let harness = chat
                .harness_session_harness
                .clone()
                .or_else(|| chat.config.as_ref().map(|c| c.harness.as_str().to_string()))
                .unwrap_or_default();
            *by_session_harness.entry(harness.clone()).or_default() += 1;
            sessions.push(serde_json::json!({
                "chatId": chat.id, "harness": harness, "sessionId": id,
                "cwd": chat.harness_session_cwd.clone().or_else(|| chat.cwd.clone()),
            }));
        }
    }
    println!("chats by host (total, with a doc here, archived):");
    for (device, (total, docs, archived)) in &by_device {
        println!("  {device}: {total}, {docs}, {archived}");
    }
    println!("harnesses: {by_harness:?}");
    println!("saved agent sessions on this Mac by harness: {by_session_harness:?}");
    println!(
        "with a doc here={with_doc} doc read failures={doc_failures} children={children} archived={archived} without a known space={no_space}"
    );

    let mut sub_docs = 0;
    let mut sub_failures = 0;
    let ids: Vec<String> = rusqlite::Connection::open(dir.join("docs.sqlite3"))?
        .prepare("SELECT doc_id FROM snapshots WHERE instr(doc_id, '--sub--') > 0")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    for id in ids {
        sub_docs += 1;
        let Some(bytes) = store.load_snapshot(&id)? else { continue };
        let doc = loro::LoroDoc::new();
        let read = doc
            .import(&bytes)
            .map_err(|e| e.to_string())
            .and_then(|_| zeron_doc::SessionDoc::from_doc(doc).read_entries().map_err(|e| e.to_string()));
        if let Err(err) = read {
            sub_failures += 1;
            eprintln!("subagent doc {id}: {err}");
        }
    }
    println!("subagent docs={sub_docs} read failures={sub_failures}");

    let mut space_hosts: BTreeMap<String, usize> = BTreeMap::new();
    for space in &spaces {
        let label = if space.device_id == crew_device { "this Mac (Crew)".into() } else { space.device_id.clone() };
        *space_hosts.entry(label).or_default() += 1;
    }
    println!("spaces by host: {space_hosts:?}");
    if let Some(path) = sessions_out {
        std::fs::write(&path, serde_json::to_vec_pretty(&sessions)?)?;
        println!("{} saved agent sessions written to {path}", sessions.len());
    }
    Ok(())
}
