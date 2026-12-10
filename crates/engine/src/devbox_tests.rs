use super::*;

const BOX: &str = "bx_23456789";

/// A synced device row for a Boat devbox, with its binding beside it.
fn remote_devbox(workspace: &crate::WorkspaceHost) -> Device {
    let device: Device = serde_json::from_value(serde_json::json!({"id": "remote", "name": "Boat", "platform": "linux"})).unwrap();
    workspace.upsert_device_row(&device);
    let binding = DevboxBinding { provider: DeviceEnvironment::Boat, id: BOX.into() };
    workspace.crew_set_device_devbox(&device.id, Some(&binding)).unwrap();
    device
}

// Failure modes: a snapshotted/forked identity can control the wrong VM, an
// unknown provider state is treated as recoverable, or a peer's readiness is
// accepted without proving the registered execution identity.
#[test]
fn host_binding_requires_current_native_identity() {
    assert_eq!(
        resolve_host_binding(true, false, Some(BOX), Some("boat"), Some(BOX)),
        Ok(Some(DevboxBinding { provider: DeviceEnvironment::Boat, id: BOX.into() }))
    );
    assert_eq!(
        resolve_host_binding(true, true, None, Some("namespace"), Some("abcdefgh23456")),
        Ok(Some(DevboxBinding { provider: DeviceEnvironment::Namespace, id: "abcdefgh23456".into() }))
    );
    assert_eq!(
        resolve_host_binding(false, false, None, None, None),
        Ok(None)
    );
    for result in [
        resolve_host_binding(true, false, Some(BOX), None, None),
        resolve_host_binding(true, false, None, Some("boat"), Some(BOX)),
        resolve_host_binding(false, false, Some(BOX), Some("boat"), Some(BOX)),
        resolve_host_binding(true, false, Some("bx_abcdefgh"), Some("boat"), Some(BOX)),
        resolve_host_binding(true, false, Some(BOX), Some("boat"), Some("../../other")),
        resolve_host_binding(true, false, None, None, Some(BOX)),
        resolve_host_binding(true, true, None, None, None),
        resolve_host_binding(true, false, None, Some("namespace"), Some("abcdefgh23456")),
        resolve_host_binding(
            true,
            true,
            Some(BOX),
            Some("namespace"),
            Some("abcdefgh23456"),
        ),
        resolve_host_binding(true, true, Some(BOX), Some("boat"), Some(BOX)),
    ] {
        assert!(result.is_err());
    }
}

#[test]
fn lifecycle_selection_never_recovers_or_replaces_a_machine() {
    for state in ["archived", "stopped"] {
        let bytes =
            serde_json::to_vec(&serde_json::json!({"sandbox":{"id":BOX,"state":state}})).unwrap();
        assert_eq!(wake_action(&bytes, BOX), Ok(WakeAction::Resume));
    }
    for state in [
        "ready",
        "running",
        "idle",
        "provisioning",
        "provisioned",
        "restoring",
        "cloning",
    ] {
        let bytes =
            serde_json::to_vec(&serde_json::json!({"sandbox":{"id":BOX,"state":state}})).unwrap();
        assert_eq!(wake_action(&bytes, BOX), Ok(WakeAction::Connect));
    }
    for value in [
        serde_json::json!({"sandbox":{"id":"bx_abcdefgh","state":"archived"}}),
        serde_json::json!({"sandbox":{"id":BOX,"state":"archiving"}}),
        serde_json::json!({"sandbox":{"id":BOX,"state":"error"}}),
        serde_json::json!({"sandbox":{"id":BOX,"state":"unknown"}}),
        serde_json::json!({"ok":false,"sandbox":{"id":BOX,"state":"ready"}}),
    ] {
        assert!(wake_action(&serde_json::to_vec(&value).unwrap(), BOX).is_err());
    }
    assert!(wake_action(b"not JSON", BOX).is_err());
    // A machine still saving, or in a state Boat may leave, is worth looking at
    // again later (a send's wake tries again; looking changes nothing). A
    // machine Boat didn't confirm is not.
    for state in ["archiving", "stopping", "error", "unknown"] {
        let bytes = serde_json::to_vec(&serde_json::json!({"sandbox":{"id":BOX,"state":state}})).unwrap();
        assert!(wake_action(&bytes, BOX).unwrap_err().is_transient(), "{state}");
    }
    for value in [
        serde_json::json!({"sandbox":{"id":"bx_abcdefgh","state":"archived"}}),
        serde_json::json!({"ok":false,"sandbox":{"id":BOX,"state":"ready"}}),
    ] {
        assert!(!wake_action(&serde_json::to_vec(&value).unwrap(), BOX).unwrap_err().is_transient());
    }
}

// Failure mode: a send's wake gives up on a passing provider error, or tries
// again for half an hour after the person's sign-in or billing refused it.
#[test]
fn only_a_provider_refusal_is_final() {
    assert!(!provider_failure(b"", b"Error: unauthorized").is_transient());
    assert!(!provider_failure(b"{\"error\":\"billing_required\"}", b"").is_transient());
    assert!(provider_failure(b"", b"Error: 502 Bad Gateway").is_transient());
}

// Failure mode: a send's wake of one box, trying again for up to half an
// hour, holds up the person's Wake of another.
#[tokio::test]
async fn a_device_s_wake_never_waits_for_another_s() {
    let first = gate("devbox-a");
    let _held = first.lock().await;
    assert!(gate("devbox-b").try_lock().is_ok());
    assert!(gate("devbox-a").try_lock().is_err());
}

#[test]
fn ready_peer_must_match_exact_provider_device_and_synced_scope() {
    for (provider, id) in [
        (DeviceEnvironment::Boat, BOX),
        (DeviceEnvironment::Namespace, "abcdefgh23456"),
    ] {
        let binding = DevboxBinding { provider, id: id.into() };
        let ready = serde_json::json!({"deviceId":"peer", "devboxProvider":provider, "devboxId":id,
            "workspaceScope":"synced", "capabilities":["native"]});
        assert_eq!(verify_peer(&ready, "peer", &binding), Ok(vec!["native"]));
        for (field, value) in [
            ("deviceId", serde_json::json!("other")),
            ("devboxProvider", serde_json::Value::Null),
            ("devboxId", serde_json::json!("other")),
            ("workspaceScope", serde_json::json!("local")),
            ("capabilities", serde_json::json!([42])),
        ] {
            let mut wrong = ready.clone();
            wrong[field] = value;
            assert!(verify_peer(&wrong, "peer", &binding).is_err());
        }
    }
}

// Failure mode: the woken engine's row never matches what it says of itself,
// because each side lists capabilities the other never does, so every wake
// waits out its whole budget.
#[test]
fn a_woken_peer_matches_its_row_on_the_capabilities_both_sides_list() {
    let row = ["b", zeron_proto::CLOUD_SESSION_CAPABILITY, "a", zeron_proto::relay_gen::CHAT_RELAY_CAPABILITY];
    let info = ["a", zeron_proto::capabilities::DESKTOP_NOTIFICATIONS_V1, "b"];
    assert_eq!(shared_capabilities(row), shared_capabilities(info));
    assert_ne!(shared_capabilities(["a", "b"]), shared_capabilities(["a"]));
}

// Failure mode: a controller wakes a machine into another app's channel (Crew
// Staging's engine shares this build's deployment), so the woken engine isn't
// the one this desktop syncs with; or a build without a devbox channel starts one.
#[test]
fn the_build_selects_the_host_channel() {
    assert_eq!(HostChannel::for_flavor(Some("zgx-canary")), Ok(HostChannel::ZgxCanary));
    assert_eq!(HostChannel::for_flavor(Some("zgx-production")), Ok(HostChannel::ZgxProduction));
    for flavor in [None, Some("zgx-dev"), Some("staging"), Some("production"), Some("")] {
        assert!(HostChannel::for_flavor(flavor).is_err(), "{flavor:?}");
    }
}

// Failure mode: wake starts one fixed channel's helper, which a machine set up
// for another channel refuses, so it never comes online. The names are the
// devbox skill's `crew-devbox-autostart` channels.
#[cfg(unix)]
#[tokio::test]
async fn host_start_runs_the_controller_channel_helper() {
    use std::os::unix::fs::PermissionsExt;
    for (channel, name) in [(HostChannel::ZgxCanary, "zgx-canary"), (HostChannel::ZgxProduction, "production")] {
        for (provider, id) in [(DeviceEnvironment::Boat, BOX), (DeviceEnvironment::Namespace, "abcdefgh23456")] {
            let temp = tempfile::tempdir().unwrap();
            let helper = temp.path().join(".local/bin/crew-devbox-autostart");
            std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
            let seen = temp.path().join("seen");
            std::fs::write(&helper, format!("#!/bin/sh\nprintf '%s' \"$*\" > '{}'\n", seen.display())).unwrap();
            std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
            let home = temp.path().display();
            // Boat: `--no-update --json info ID`, then `--no-update --json exec ID --timeout 180 COMMAND`.
            // Namespace: `exec ID -- sh -c COMMAND`.
            let script = if provider == DeviceEnvironment::Boat {
                format!("#!/bin/sh\nif [ \"$3\" = info ]; then\n  printf '%s' '{{\"sandbox\":{{\"id\":\"{BOX}\",\"state\":\"ready\"}}}}'\nelse\n  shift 6\n  exec env HOME='{home}' /bin/sh -c \"$1\"\nfi\n")
            } else {
                format!("#!/bin/sh\nshift 3\nexec env HOME='{home}' \"$@\"\n")
            };
            let executable = temp.path().join("provider");
            std::fs::write(&executable, script).unwrap();
            std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
            let stop = CancellationToken::new();
            prepare_host(&ProviderCli::at(&executable), provider, id, channel, &stop, &|| Ok(())).await.unwrap();
            assert_eq!(std::fs::read_to_string(&seen).unwrap(), name, "{provider:?}");
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn bounded_cli_capture_surfaces_excess_output_without_retaining_it() {
    let stop = CancellationToken::new();
    let result = run_cli(
        &ProviderCli::at("/bin/sh"),
        &["-c", "dd if=/dev/zero bs=1024 count=80 2>/dev/null"],
        Duration::from_secs(5),
        &stop,
    )
    .await;
    assert!(matches!(result, Err(error) if error.to_string().contains("output exceeded")));
}

#[cfg(unix)]
#[tokio::test]
async fn cancelled_cli_cannot_leave_its_child_running() {
    let temp = tempfile::tempdir().unwrap();
    let pid_file = temp.path().join("owned-child");
    let script = format!("sleep 60 & echo $! > '{}'; wait", pid_file.display());
    let stop = CancellationToken::new();
    let cancel = stop.clone();
    let pid_path = pid_file.clone();
    let watcher = tokio::spawn(async move {
        // Wait on the fixture's own process start, not a provider/entity poll.
        for _ in 0..100 {
            if pid_path.exists() {
                cancel.cancel();
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("fixture child did not start");
    });
    let result = run_cli(
        &ProviderCli::at("/bin/sh"),
        &["-c", &script],
        Duration::from_secs(5),
        &stop,
    )
    .await;
    watcher.await.unwrap();
    assert!(matches!(result, Err(error) if error.to_string().contains("cancelled")));
    let child: libc::pid_t = std::fs::read_to_string(pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // Killed descendants can briefly remain as zombies; no live workload may survive.
    let output = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &child.to_string()])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&output.stdout);
    assert!(
        state.trim().is_empty() || state.trim().starts_with('Z'),
        "child remains live: {state}"
    );
}

#[tokio::test]
async fn pre_cancelled_cli_never_attempts_to_spawn() {
    let stop = CancellationToken::new();
    stop.cancel();
    let missing = tempfile::tempdir().unwrap();
    let result = run_cli(&ProviderCli::at(missing.path().join("must-not-be-spawned")), &[], Duration::from_secs(5), &stop).await;
    assert!(matches!(result, Err(error) if error.to_string().contains("cancelled")));
}

#[tokio::test]
async fn reconnect_burst_still_rechecks_peer_readiness() {
    let (_devices_tx, mut devices) = tokio::sync::watch::channel(Vec::new());
    let (online_tx, mut online) = tokio::sync::broadcast::channel(1);
    online_tx.send(()).unwrap();
    online_tx.send(()).unwrap();
    wait_for_readiness_change(&mut devices, &mut online).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn dropped_cli_future_kills_descendants_without_an_explicit_cancel() {
    let temp = tempfile::tempdir().unwrap();
    let pid_file = temp.path().join("dropped-child");
    let script = format!("sleep 60 & echo $! > '{}'; wait", pid_file.display());
    let stop = CancellationToken::new();
    let args = ["-c", script.as_str()];
    let shell = ProviderCli::at("/bin/sh");
    let mut operation = Box::pin(run_cli(&shell, &args, Duration::from_secs(60), &stop));
    tokio::select! {
        result = &mut operation => panic!("fixture exited before drop: {result:?}"),
        _ = async {
            for _ in 0..100 {
                if pid_file.exists() { return; }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("fixture child did not start");
        } => {}
    }
    // The total wake deadline drops the provider future, not its token.
    drop(operation);
    let child: libc::pid_t = std::fs::read_to_string(pid_file).unwrap().trim().parse().unwrap();
    let output = std::process::Command::new("ps").args(["-o", "stat=", "-p", &child.to_string()]).output().unwrap();
    let state = String::from_utf8_lossy(&output.stdout);
    assert!(state.trim().is_empty() || state.trim().starts_with('Z'), "child remains live after drop: {state}");
}

#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn wake_deadline_includes_waiting_for_another_wake() {
    let temp = tempfile::tempdir().unwrap();
    let core = crate::EngineCore::assemble_with_profile(
        crate::EngineProfile::local(temp.path()).unwrap(),
        Arc::new(crate::HarnessRegistry::new()), zeron_proto::HarnessId::Omp, None,
    ).unwrap();
    let links = LinkCache::new(zeron_rpc::LinkCacheConfig::new(
        "https://unused.invalid", Arc::new(zeron_rpc::StaticToken("unused".into())),
    ));
    let device = remote_devbox(&core.workspace);
    let gate = gate(&device.id);
    let _held = gate.lock().await;
    let authorize = || Ok(());
    let operation = wake(&core.workspace, &links, &device.id, HostChannel::ZgxCanary, &authorize);
    tokio::pin!(operation);
    tokio::select! {
        result = &mut operation => panic!("wake escaped its occupied gate: {result:?}"),
        _ = tokio::task::yield_now() => {}
    }
    // Failure mode: the whole wake gets less than its steps' combined limits, so a
    // cold Boat wake (167 s on 2026-11-03) times out while each step is in bounds.
    let budget = Duration::from_secs(zeron_proto::DEVBOX_WAKE_TIMEOUT_SECS);
    tokio::time::advance(budget - Duration::from_secs(1)).await;
    tokio::select! {
        result = &mut operation => panic!("wake gave up before its budget: {result:?}"),
        _ = tokio::task::yield_now() => {}
    }
    tokio::time::advance(Duration::from_secs(1)).await;
    // Out of time is worth another try: a send's wake makes one.
    assert!(matches!(operation.await, Err(error) if error.to_string().contains("timed out") && error.is_transient()));
    core.sessions.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn queued_wake_rejects_a_changed_binding_before_provider_operations() {
    let temp = tempfile::tempdir().unwrap();
    let core = crate::EngineCore::assemble_with_profile(
        crate::EngineProfile::local(temp.path()).unwrap(),
        Arc::new(crate::HarnessRegistry::new()), zeron_proto::HarnessId::Omp, None,
    ).unwrap();
    let links = LinkCache::new(zeron_rpc::LinkCacheConfig::new(
        "https://unused.invalid", Arc::new(zeron_rpc::StaticToken("unused".into())),
    ));
    let device = remote_devbox(&core.workspace);
    let gate = gate(&device.id);
    let held = gate.lock().await;
    let authorize = || Ok(());
    let operation = wake(&core.workspace, &links, &device.id, HostChannel::ZgxCanary, &authorize);
    tokio::pin!(operation);
    assert!(futures::poll!(operation.as_mut()).is_pending());
    // Removing the binding also keeps the unfixed path provider-free.
    core.workspace.crew_set_device_devbox(&device.id, None).unwrap();
    drop(held);
    assert!(matches!(operation.await, Err(error) if error.to_string().contains("binding changed")));
    core.sessions.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn boat_start_supplies_only_a_missing_native_identity() {
    use std::os::unix::fs::PermissionsExt;
    for (native, expected) in [(None, BOX), (Some("bx_abcdefgh"), "bx_abcdefgh")] {
        let temp = tempfile::tempdir().unwrap();
        let helper = temp.path().join(".local/bin/crew-devbox-autostart");
        std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
        let seen = temp.path().join("seen");
        std::fs::write(&helper, format!(
            "#!/bin/sh\nprintf '%s %s' \"${{BOAT_ID-unset}}\" \"$1\" > '{}'\n", seen.display(),
        )).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let identity = native.map_or("-u BOAT_ID".to_owned(), |id| format!("BOAT_ID={id}"));
        let executable = temp.path().join("boat");
        std::fs::write(&executable, format!(
            "#!/bin/sh\nif [ \"$3\" = info ]; then\n  printf '%s' '{{\"sandbox\":{{\"id\":\"{BOX}\",\"state\":\"ready\"}}}}'\nelse\n  shift 6\n  exec env {identity} HOME='{}' /bin/sh -c \"$1\"\nfi\n",
            temp.path().display(),
        )).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let stop = CancellationToken::new();
        prepare_host(&ProviderCli::at(&executable), DeviceEnvironment::Boat, BOX, HostChannel::ZgxCanary, &stop, &|| Ok(())).await.unwrap();
        assert_eq!(std::fs::read_to_string(&seen).unwrap(), format!("{expected} zgx-canary"));
    }
    let temp = tempfile::tempdir().unwrap();
    let executable = temp.path().join("boat");
    let invoked = temp.path().join("invoked");
    std::fs::write(&executable, format!("#!/bin/sh\ntouch '{}'\n", invoked.display())).unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let stop = CancellationToken::new();
    let forged = format!("{BOX}\"; touch pwned; \"");
    assert!(prepare_host(&ProviderCli::at(&executable), DeviceEnvironment::Boat, &forged, HostChannel::ZgxCanary, &stop, &|| Ok(())).await.is_err());
    assert!(!invoked.exists(), "an invalid Boat ID must not reach the provider CLI");
}

#[cfg(unix)]
#[tokio::test]
async fn provider_preparation_rechecks_authority_between_commands() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let executable = temp.path().join("boat");
    let inspected = temp.path().join("inspected");
    let mutated = temp.path().join("mutated");
    std::fs::write(&executable, format!(
        "#!/bin/sh\nif [ \"$3\" = info ]; then\n  touch '{}'\n  printf '%s' '{{\"sandbox\":{{\"id\":\"{BOX}\",\"state\":\"archived\"}}}}'\nelse\n  touch '{}'\nfi\n",
        inspected.display(), mutated.display(),
    )).unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let authorize = || {
        if inspected.exists() { Err("Controller scope changed".to_owned()) } else { Ok(()) }
    };
    let stop = CancellationToken::new();
    let result = prepare_host(&ProviderCli::at(&executable), DeviceEnvironment::Boat, BOX, HostChannel::ZgxCanary, &stop, &authorize).await;
    assert!(matches!(result, Err(error) if error.to_string() == "Controller scope changed"));
    assert!(inspected.exists());
    assert!(!mutated.exists(), "revoked authority must not resume or exec the machine");
}

// Failure mode: a desktop engine runs with its agents' own HOME and a bare
// PATH, so it never finds the person's Boat CLI, or finds it signed out
// (Crew.app's agents' home has no Boat sign-in; the canary's has one).
#[cfg(unix)]
#[test]
fn a_desktop_engine_runs_boat_where_the_person_signed_in() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let (own, account) = (temp.path().join("agents"), temp.path().join("person"));
    let boat = account.join(".local/bin/boat");
    std::fs::create_dir_all(boat.parent().unwrap()).unwrap();
    std::fs::write(&boat, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&boat, std::fs::Permissions::from_mode(0o755)).unwrap();
    let sign_in = |home: &Path| {
        let config = home.join(BOAT_SIGN_IN);
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(config, "{}").unwrap();
    };
    let bare = std::ffi::OsString::from("/usr/bin:/bin:/usr/sbin:/sbin");
    let find = |own: &Path| {
        ProviderCli::find_in(DeviceEnvironment::Boat, Some(bare.as_os_str()), Some(own), Some(&account)).unwrap()
    };
    // Signed in nowhere: found, and run as it was.
    assert_eq!(find(&own).path, boat);
    assert_eq!(find(&own).home, None);
    // Signed in in the account's home only: run there.
    sign_in(&account);
    assert_eq!(find(&own).home.as_deref(), Some(account.as_path()));
    // A devbox, or a shell: its HOME is the account's.
    assert_eq!(find(&account).home, None);
    // A copy in the engine's own home, which its agents can write, never
    // runs with the person's sign-in.
    let planted = own.join(".local/bin/boat");
    std::fs::create_dir_all(planted.parent().unwrap()).unwrap();
    std::fs::write(&planted, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&planted, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(find(&own).path, boat);
    std::fs::remove_file(&boat).unwrap();
    let found = ProviderCli::find_in(DeviceEnvironment::Boat, Some(bare.as_os_str()), Some(&own), Some(&account));
    assert!(found.is_err() || found.is_ok_and(|cli| cli.path != planted));
    // Signed in in its own HOME too: that sign-in is the one it uses, as can
    // a copy there.
    sign_in(&own);
    assert_eq!(find(&own).home, None);
    assert_eq!(find(&own).path, planted);
}
