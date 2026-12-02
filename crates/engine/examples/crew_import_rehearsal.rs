//! Rehearse a Crew profile import offline (no Edge): a synced profile at
//! `<data>/orgs/rehearsal/user` (a copy of the target's store) imports the Crew
//! copy at `<data>/imports/<name>`, and this prints what landed.
//!
//!   cargo run -p zeron-engine --example crew_import_rehearsal -- <data> <copy>
use std::collections::BTreeMap;
use std::sync::Arc;

use zeron_engine::local_import::ImportEvent;
use zeron_engine::{EngineCore, EngineProfile, HarnessId, default_registry};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt().with_max_level(tracing::Level::WARN).with_writer(std::io::stderr).init();
    let mut args = std::env::args().skip(1);
    let data = std::path::PathBuf::from(args.next().ok_or("data dir")?);
    let copy = std::path::PathBuf::from(args.next().ok_or("copy")?);
    let core = EngineCore::assemble_with_profile(
        EngineProfile::synced(&data, "rehearsal", "user"),
        Arc::new(default_registry()),
        HarnessId::Mock,
        None,
    )?;
    let here = core.device_id.clone();
    let before_chats = core.workspace.watch_chats().borrow().len();
    let before_spaces = core.workspace.read_spaces()?.len();
    println!("device {here}; before: {before_chats} chats, {before_spaces} projects");

    let importer = core.local_import.clone().ok_or("no importer")?.for_crew(&copy)?;
    let status = importer.status()?;
    println!("status: {}", serde_json::to_string(&status)?);
    let started = std::time::Instant::now();
    let mut summary = None;
    importer.run(|event| {
        if let ImportEvent::Summary { .. } = &event {
            summary = Some(serde_json::to_value(&event).unwrap());
        }
    })?;
    let summary = summary.ok_or("no summary")?;
    let errors = summary["errors"].as_array().cloned().unwrap_or_default();
    println!(
        "summary in {:?}: importedChats={} importedSpaces={} skippedChats={} skippedSpaces={} ledger={} errors={}",
        started.elapsed(),
        summary["importedChats"], summary["importedSpaces"], summary["skippedChats"],
        summary["skippedSpaces"], summary["ledgerRowsMerged"], errors.len()
    );
    for error in errors.iter().take(10) {
        println!("  error: {error}");
    }

    let chats = core.workspace.watch_chats().borrow().clone();
    let spaces = core.workspace.read_spaces()?;
    let mut hosts: BTreeMap<&str, (usize, usize, usize)> = BTreeMap::new();
    for chat in &chats {
        let host = if chat.device_id == here { "this device" } else { "other hosts" };
        let slot = hosts.entry(host).or_default();
        slot.0 += 1;
        if !chat.archived {
            slot.1 += 1;
        }
        if chat.space_id.is_none() {
            slot.2 += 1;
        }
    }
    println!("after: {} chats, {} projects; by host (chats, active, projectless): {hosts:?}", chats.len(), spaces.len());
    let known: std::collections::HashSet<&str> = spaces.iter().map(|s| s.id.as_str()).collect();
    let dangling_here = chats
        .iter()
        .filter(|c| c.device_id == here && c.space_id.as_deref().is_some_and(|id| !known.contains(id)))
        .count();
    println!("this device's chats with a missing project (the orphan sweep would delete): {dangling_here}");
    for space in &spaces {
        println!("  project {} on {}: {}", &space.id[..space.id.len().min(8)], if space.device_id == here { "here" } else { &space.device_id }, space.path);
    }

    // Transcripts open through the doc host (born chat2, offline).
    let mut opened = 0;
    let mut entries = 0;
    let mut failures = Vec::new();
    let mut sample: Vec<&zeron_proto::Chat> = chats.iter().filter(|c| c.device_id == here && !c.archived).collect();
    sample.truncate(15);
    for chat in sample {
        match core.doc_host.open(&chat.id) {
            Ok(handle) => match handle.doc().read_entries() {
                Ok(read) => {
                    opened += 1;
                    entries += read.len();
                }
                Err(err) => failures.push(format!("{}: {err}", chat.id)),
            },
            Err(err) => failures.push(format!("{}: {err}", chat.id)),
        }
    }
    println!("opened {opened} active transcripts here ({entries} entries); failures: {failures:?}");

    // Crew's upload paths read from the copy.
    let source: serde_json::Value = serde_json::from_slice(&std::fs::read(copy.join("crew-source.json"))?)?;
    let named_root = std::path::PathBuf::from(source["uploadsRoot"].as_str().unwrap_or_default());
    let mut read_ok = 0;
    let mut read_err = Vec::new();
    for entry in std::fs::read_dir(copy.join("uploads"))?.flatten().take(25) {
        if !entry.file_type()?.is_file() {
            continue;
        }
        let named = named_root.join(entry.file_name());
        match core.uploads.read_chunk(named.to_str().unwrap_or_default(), 0, &[]) {
            Ok(_) => read_ok += 1,
            Err(err) => read_err.push(format!("{}: {err}", entry.file_name().to_string_lossy())),
        }
    }
    println!("Crew upload paths read: {read_ok} ok; refused: {read_err:?}");
    core.shutdown().await;
    Ok(())
}
