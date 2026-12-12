//! Crew: a Scaffold sandbox session's chat row (docs/crew/zgx-thin-port.md,
//! "Scaffold sandboxes"). Its controller, the desktop that made the sandbox,
//! publishes the row with Crew's `crew` field: the owner, scope and sandbox
//! environment the Edge admits the sandbox's host by
//! (`edge/src/crew/registry-scope.ts`, `bindingMatches`). Upstream's `Chat`
//! has no such field, so it is written beside the typed row, on the same
//! row.

use super::*;

impl RegistryDoc {
    /// A live chat row's Crew metadata as written (none on an upstream chat).
    pub fn crew_chat_metadata(&self, chat_id: &str) -> Option<Value> {
        self.overlay_row(KIND_CHATS, chat_id)
            .filter(|row| !row.deleted)?
            .fields
            .get("crew")
            .filter(|value| !value.is_null())
            .cloned()
    }

    /// Publish a sandbox session's chat: a new row whole (`whole`), else the
    /// existing row's host, room, folder and (when given) config; and its
    /// Crew metadata, in the same batch.
    pub fn crew_publish_chat(&mut self, chat: &Chat, crew: &Value, whole: bool) -> Result<(), DocError> {
        self.crew_publish_chat_with_reset(chat, crew, whole, false)
    }

    /// Publish a sandbox session's chat and optionally tombstone its prior
    /// native session association (used on an explicit `Start` new epoch).
    pub fn crew_publish_chat_with_reset(
        &mut self,
        chat: &Chat,
        crew: &Value,
        whole: bool,
        reset_native: bool,
    ) -> Result<(), DocError> {
        if whole {
            self.upsert_chat(chat)?;
            self.write(KIND_CHATS, &chat.id, OpKind::Update, fields([("crew", crew.clone())]));
            return Ok(());
        }
        let mut set = fields([
            ("deviceId", json!(chat.device_id)),
            ("roomGen", chat.room_gen.map(|g| json!(g)).unwrap_or(Value::Null)),
            ("crew", crew.clone()),
        ]);
        if let Some(cwd) = &chat.cwd {
            set.insert("cwd".into(), json!(cwd));
        }
        if let Some(config) = &chat.config {
            set.insert("config".into(), serde_json::to_value(config)?);
        }
        if reset_native {
            set.insert("harnessSessionId".into(), json!(""));
            set.insert("harnessSessionCwd".into(), Value::Null);
        }
        self.write(KIND_CHATS, &chat.id, OpKind::Update, set);
        Ok(())
    }

    /// A device's devbox (docs/crew/crew-devboxes.md): the provider and
    /// machine id its own engine writes beside upstream's typed row, as
    /// Crew's rows carry them (`devboxProvider`, `devboxId`). None on an
    /// ordinary host, or when the columns don't name a valid machine.
    pub fn crew_device_devbox(&self, device_id: &str) -> Option<zeron_proto::DevboxBinding> {
        let row = self.overlay_row(KIND_DEVICES, device_id).filter(|row| !row.deleted)?;
        zeron_proto::DevboxBinding::from_columns(
            row.fields.get("devboxProvider").and_then(Value::as_str),
            row.fields.get("devboxId").and_then(Value::as_str),
        )
    }

    /// Write this engine's own device's devbox, or clear it, beside its typed
    /// row (writer discipline: callers pass their OWN device). Only a change
    /// is written; `false` when there's nothing to write or no such row.
    pub fn crew_set_device_devbox(
        &mut self,
        device_id: &str,
        binding: Option<&zeron_proto::DevboxBinding>,
    ) -> Result<bool, DocError> {
        let Some(row) = self.overlay_row(KIND_DEVICES, device_id).filter(|row| !row.deleted) else {
            return Ok(false);
        };
        let column = |name: &str| row.fields.get(name).cloned().unwrap_or(Value::Null);
        let now = (column("devboxProvider"), column("devboxId"));
        let wanted = match binding {
            Some(binding) => (json!(binding.provider.as_str()), json!(binding.id)),
            None => (Value::Null, Value::Null),
        };
        if now == wanted {
            return Ok(false);
        }
        self.write(
            KIND_DEVICES,
            device_id,
            OpKind::Update,
            fields([("devboxProvider", wanted.0), ("devboxId", wanted.1)]),
        );
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(device: &str) -> Chat {
        Chat {
            id: "chat-1".into(),
            device_id: device.into(),
            title: None,
            archived: false,
            cwd: Some("/workspace/ashler-platform".into()),
            branch: None,
            checkout_id: None,
            source_context: None,
            config: None,
            last_message_preview: None,
            last_message_at: None,
            created_at: chrono::Utc::now(),
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            space_id: None,
            last_seen_at: None,
            room_gen: Some(2),
            parent_chat_id: None,
            child_kind: None,
            sleep: None,
        }
    }

    /// The row keeps the typed chat and Crew's field beside it; a later
    /// publish moves the host and replaces the metadata, and an upstream
    /// write to the row leaves the metadata as it was.
    #[test]
    fn a_sandbox_chat_carries_crew_s_metadata_beside_the_typed_row() {
        let mut doc = RegistryDoc::new("desktop");
        let crew = json!({"ownerSubject": "owner@example.com", "sessionId": "chat-1"});
        doc.crew_publish_chat(&chat("comet-scaffold-sbx-e1"), &crew, true).unwrap();
        assert_eq!(doc.chat("chat-1").unwrap().unwrap().device_id, "comet-scaffold-sbx-e1");
        assert_eq!(doc.crew_chat_metadata("chat-1"), Some(crew));
        let moved = json!({"ownerSubject": "owner@example.com", "sessionId": "chat-1", "epoch": 2});
        doc.crew_publish_chat(&chat("comet-scaffold-sbx-e2"), &moved, false).unwrap();
        doc.rename_chat("chat-1", "Renamed").unwrap();
        let row = doc.chat("chat-1").unwrap().unwrap();
        assert_eq!((row.device_id.as_str(), row.title.as_deref()), ("comet-scaffold-sbx-e2", Some("Renamed")));
        assert_eq!(doc.crew_chat_metadata("chat-1"), Some(moved));
        assert_eq!(doc.crew_chat_metadata("missing"), None);
    }

    /// A devbox's binding rides beside its typed device row: written once,
    /// left alone while it holds, kept through upstream's own upserts of the
    /// row, and cleared when the host is no longer a devbox.
    #[test]
    fn a_devbox_s_binding_rides_beside_its_device_row() {
        let mut doc = RegistryDoc::new("devbox");
        let device = Device {
            id: "devbox".into(),
            name: "devbox-y54ptvkr".into(),
            platform: "linux".into(),
            last_seen_at: None,
            created_at: None,
            version: None,
            cursor_sdk_version: None,
            capabilities: Vec::new(),
        };
        let boat = zeron_proto::DevboxBinding::from_columns(Some("boat"), Some("bx_y54ptvkr")).unwrap();
        // No row yet: nothing to write beside.
        assert!(!doc.crew_set_device_devbox("devbox", Some(&boat)).unwrap());
        doc.upsert_device(&device).unwrap();
        assert_eq!(doc.crew_device_devbox("devbox"), None);
        assert!(doc.crew_set_device_devbox("devbox", Some(&boat)).unwrap());
        assert!(!doc.crew_set_device_devbox("devbox", Some(&boat)).unwrap(), "an unchanged binding isn't rewritten");
        doc.upsert_device(&device).unwrap();
        assert_eq!(doc.crew_device_devbox("devbox"), Some(boat));
        assert_eq!(doc.read_devices().unwrap()[0].name, "devbox-y54ptvkr", "the typed row reads as before");
        assert!(doc.crew_set_device_devbox("devbox", None).unwrap());
        assert_eq!(doc.crew_device_devbox("devbox"), None);
        assert_eq!(doc.crew_device_devbox("missing"), None);
    }
}
