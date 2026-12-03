//! Desktop controller RPCs for mobile and remote Crew clients
//! (`crew.status`, `scaffold.refresh`, `scaffold.control`, `scaffold.outcome`,
//! `scaffold.reconcile`, `ResolveCrewSessionLink`), backed by `CrewCloud`'s
//! verified Platform client, command ledger, and workspace publisher.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeron_proto::crew::{
    AgentRoute, CollaborationScope, CrewChatMetadata, CrewSessionLink,
    ScaffoldEnvironmentControl, ScaffoldEnvironmentControlResult, ScaffoldEnvironmentSnapshot,
    ScaffoldLifecycle, ScaffoldSessionLink, SessionRoomProjection, is_cloud_session_id,
    is_scaffold_id,
};
use zeron_rpc::{RpcError, RpcReply};

use super::scaffold::{Attachment, CreateOptions, ScaffoldError, SessionEnvironment, scope_from_proto};
use super::{Controller, CrewCloud, failed, refused};
use crate::auth::ScaffoldScope;

const LINK_SCHEMES: &[&str] = &[
    "crew-zgx-canary",
    "comet-staging",
    "comet",
    "crew-staging",
    "crew",
    "crew-upstream-canary",
];

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ControllerCommand {
    principal_id: String,
    control: ScaffoldEnvironmentControl,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlOutcome {
    pub command_id: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<ScaffoldEnvironmentControlResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn denied(message: impl ToString) -> RpcError {
    RpcError::Capability(message.to_string())
}

fn bad(message: impl ToString) -> RpcError {
    RpcError::BadParams(message.to_string())
}

fn unknown_outcome(id: &str, error: &str) -> ControlOutcome {
    ControlOutcome {
        command_id: id.to_owned(),
        status: "unknown".to_owned(),
        result: None,
        error: Some(error.to_owned()),
    }
}

fn validate_command_id(id: &str) -> Result<(), RpcError> {
    if id.trim().is_empty()
        || id.len() > 512
        || id.starts_with("create:")
        || id.starts_with("attach:")
        || id.ends_with(":binding")
        || id.ends_with(":start-response")
    {
        return Err(bad("Invalid immutable command ID"));
    }
    Ok(())
}

fn control_scope(control: &ScaffoldEnvironmentControl) -> &CollaborationScope {
    match control {
        ScaffoldEnvironmentControl::Inspect { scope, .. }
        | ScaffoldEnvironmentControl::Create { scope, .. }
        | ScaffoldEnvironmentControl::Pause { scope, .. }
        | ScaffoldEnvironmentControl::Resume { scope, .. }
        | ScaffoldEnvironmentControl::Start { scope, .. }
        | ScaffoldEnvironmentControl::Stop { scope, .. }
        | ScaffoldEnvironmentControl::Attach { scope, .. }
        | ScaffoldEnvironmentControl::UpdateAgentRoute { scope, .. }
        | ScaffoldEnvironmentControl::HandoffOmpSession { scope, .. } => scope,
    }
}

fn control_sandbox_id(control: &ScaffoldEnvironmentControl) -> Option<&str> {
    match control {
        ScaffoldEnvironmentControl::Create { .. } => None,
        ScaffoldEnvironmentControl::Inspect { sandbox_id, .. }
        | ScaffoldEnvironmentControl::Pause { sandbox_id, .. }
        | ScaffoldEnvironmentControl::Resume { sandbox_id, .. }
        | ScaffoldEnvironmentControl::Start { sandbox_id, .. }
        | ScaffoldEnvironmentControl::Stop { sandbox_id, .. }
        | ScaffoldEnvironmentControl::Attach { sandbox_id, .. }
        | ScaffoldEnvironmentControl::UpdateAgentRoute { sandbox_id, .. }
        | ScaffoldEnvironmentControl::HandoffOmpSession { sandbox_id, .. } => Some(sandbox_id),
    }
}

fn control_route(control: &ScaffoldEnvironmentControl) -> Option<&AgentRoute> {
    match control {
        ScaffoldEnvironmentControl::Create { agent_route, .. }
        | ScaffoldEnvironmentControl::UpdateAgentRoute { agent_route, .. } => Some(agent_route),
        _ => None,
    }
}

fn control_result(
    environment: &SessionEnvironment,
    attachment: Option<&Attachment>,
    owner_subject: &str,
) -> ScaffoldEnvironmentControlResult {
    let mut proto_env = environment.to_proto();
    proto_env.owner_principal = owner_subject.to_owned();
    let room_projection = attachment.and_then(|_| {
        Some(SessionRoomProjection {
            project_id: environment.scope.project_id.clone(),
            deployment_id: environment.scope.deployment_id.clone()?,
            session_id: environment.scope.session_id.clone()?,
        })
    });
    ScaffoldEnvironmentControlResult {
        environment: proto_env,
        preparation_generation: None,
        attached_device_id: attachment.map(|item| item.device_id.clone()),
        run_id: attachment.and_then(|item| item.run_id.clone()),
        room_projection,
        control_grant: attachment.map(|item| item.grant.clone()),
        handoff_native_session_id: None,
        handoff_cwd: None,
    }
}

fn validate_transition(before: &SessionEnvironment, after: &SessionEnvironment) -> Result<(), RpcError> {
    let before_id = before.sandbox().map_err(failed)?.0;
    let after_id = after.sandbox().map_err(failed)?.0;
    if before.scope != after.scope
        || !before.owner_principal.eq_ignore_ascii_case(&after.owner_principal)
        || before_id != after_id
    {
        return Err(denied("Sandbox identity changed during operation"));
    }
    if let (Ok((_, _, Some(old))), Ok((_, _, Some(new)))) = (before.sandbox(), after.sandbox())
        && new < old
    {
        return Err(denied("Stale sandbox lifecycle completion"));
    }
    Ok(())
}

fn validate_start_transition(before: &SessionEnvironment, after: &SessionEnvironment) -> Result<(), RpcError> {
    validate_transition(before, after)?;
    let (_, before_lifecycle, before_epoch) = before.sandbox().map_err(failed)?;
    let (_, after_lifecycle, after_epoch) = after.sandbox().map_err(failed)?;
    if !before_lifecycle.terminal()
        || after_lifecycle.terminal()
        || after_lifecycle == ScaffoldLifecycle::Paused
        || before_epoch.is_none_or(|epoch| epoch == 0)
        || before_epoch.and_then(|epoch| epoch.checked_add(1)) != after_epoch
        || after_epoch.is_none()
    {
        return Err(denied(
            "Explicit Start must create exactly the next nonterminal epoch for the same logical sandbox",
        ));
    }
    Ok(())
}

fn operation_observed(control: &ScaffoldEnvironmentControl, environment: &SessionEnvironment) -> bool {
    let Ok((_, lifecycle, _)) = environment.sandbox() else {
        return false;
    };
    match control {
        ScaffoldEnvironmentControl::Pause { .. } => lifecycle == ScaffoldLifecycle::Paused,
        ScaffoldEnvironmentControl::Stop { .. } => lifecycle == ScaffoldLifecycle::Stopped,
        ScaffoldEnvironmentControl::Attach { .. }
        | ScaffoldEnvironmentControl::Resume { .. }
        | ScaffoldEnvironmentControl::Start { .. } => false,
        ScaffoldEnvironmentControl::Create { .. } => !lifecycle.terminal(),
        ScaffoldEnvironmentControl::UpdateAgentRoute { agent_route, .. } => {
            environment.agent_route.as_ref() == Some(agent_route)
        }
        ScaffoldEnvironmentControl::HandoffOmpSession { .. } => false,
        ScaffoldEnvironmentControl::Inspect { .. } => true,
    }
}

fn terminal_control_error(error: &ScaffoldError) -> bool {
    error.is_rejection()
}

pub(crate) fn status_reply(
    principal_id: &str,
    project_id: &str,
    deployment_id: Option<&str>,
    role: &str,
) -> Result<RpcReply, RpcError> {
    RpcReply::value(&json!({
        "principalId": principal_id,
        "scope": {
            "projectId": project_id,
            "deploymentId": deployment_id,
        },
        "managed": true,
        "role": role,
        "runtimeVersion": env!("CARGO_PKG_VERSION"),
    }))
}

impl CrewCloud {
    /// Crew desktop-controller RPCs (`crew.status`, `scaffold.*`,
    /// `ResolveCrewSessionLink`), returning `None` for any other method.
    pub(crate) async fn controller_rpc(
        &self,
        method: &str,
        params: &Value,
    ) -> Option<Result<RpcReply, RpcError>> {
        match method {
            "crew.status" => Some(self.controller_status()),
            "scaffold.refresh" => Some(self.controller_refresh(params).await),
            "scaffold.control" => Some(self.controller_control(params).await),
            "scaffold.outcome" => Some(self.controller_outcome_rpc(params)),
            "scaffold.reconcile" => Some(self.controller_reconcile(params).await),
            "ResolveCrewSessionLink" => Some(self.controller_resolve_link(params).await),
            _ => None,
        }
    }

    fn controller_status(&self) -> Result<RpcReply, RpcError> {
        let controller = self.controller()?;
        status_reply(
            &controller.subject,
            &controller.project,
            Some(&controller.deployment),
            "local_controller",
        )
    }

    fn validate_controller_scope(
        &self,
        controller: &Controller,
        scope: &CollaborationScope,
        require_uuid_session: bool,
    ) -> Result<ScaffoldScope, RpcError> {
        if scope.project_id != controller.project
            || scope.deployment_id.as_deref() != Some(controller.deployment.as_str())
        {
            return Err(denied("Wrong Crew project, deployment, or session"));
        }
        let session = scope
            .session_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| denied("Session ID is required"))?;
        if require_uuid_session && !is_cloud_session_id(session) {
            return Err(denied("Session ID must be a canonical UUID"));
        }
        if !is_scaffold_id(session) {
            return Err(denied("Invalid Crew session ID"));
        }
        Ok(scope_from_proto(scope))
    }

    async fn controller_refresh(&self, params: &Value) -> Result<RpcReply, RpcError> {
        let controller = self.controller()?;
        let scope: CollaborationScope = zeron_rpc::parse_params(params.clone())?;
        if scope.project_id != controller.project
            || scope.deployment_id.as_deref() != Some(controller.deployment.as_str())
        {
            return Err(denied("Wrong Crew project or deployment"));
        }
        let environments = self
            .refresh(&controller)
            .await?
            .into_iter()
            .map(|environment| {
                let mut proto = environment.to_proto();
                proto.owner_principal = controller.subject.clone();
                proto
            })
            .collect();
        RpcReply::value(&ScaffoldEnvironmentSnapshot {
            environments,
            refreshed_at: crate::now_ms(),
        })
    }

    async fn controller_control(&self, params: &Value) -> Result<RpcReply, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Input {
            command_id: String,
            control: ScaffoldEnvironmentControl,
        }
        let controller = self.controller()?;
        let input: Input = zeron_rpc::parse_params(params.clone())?;
        validate_command_id(&input.command_id)?;
        let require_uuid = matches!(input.control, ScaffoldEnvironmentControl::Create { .. });
        let scope = self.validate_controller_scope(
            &controller,
            control_scope(&input.control),
            require_uuid,
        )?;
        match &input.control {
            ScaffoldEnvironmentControl::Create {
                region,
                agent_route,
                ..
            } => {
                agent_route.validate().map_err(bad)?;
                if let Some(requested) = region.as_deref()
                    && self.inner.region.as_deref() != Some(requested)
                {
                    return Err(denied(
                        "This Crew creates sandboxes only in its configured region",
                    ));
                }
            }
            ScaffoldEnvironmentControl::UpdateAgentRoute { agent_route, .. } => {
                agent_route.validate().map_err(bad)?;
            }
            ScaffoldEnvironmentControl::HandoffOmpSession { .. } => {
                return Err(refused("Session handoff to Scaffold is not available on zgx yet."));
            }
            _ => {}
        }

        let command = ControllerCommand {
            principal_id: controller.subject.clone(),
            control: input.control.clone(),
        };
        let request_bytes = serde_json::to_vec(&command).map_err(failed)?;
        let _gate = self.inner.gate.lock().await;
        let fresh = self
            .inner
            .ledger
            .claim(&input.command_id, &request_bytes)
            .map_err(|error| match error {
                super::ledger::LedgerError::Conflict(_) => {
                    denied("Command ID was already claimed with a different request")
                }
                error => failed(error),
            })?;
        if !fresh {
            let outcome = self.read_controller_outcome(&input.command_id, &controller)?;
            if outcome.status == "confirmed"
                && let Some(result) = &outcome.result
            {
                self.publish_proto_result(
                    &controller,
                    result,
                    control_route(&input.control),
                    matches!(input.control, ScaffoldEnvironmentControl::Start { .. }),
                )?;
            }
            return RpcReply::value(&outcome);
        }

        let cancel = self.inner.stop.child_token();
        let client = self.inner.hosts.client();

        let before = if !matches!(input.control, ScaffoldEnvironmentControl::Inspect { .. })
            && let Some(sandbox_id) = control_sandbox_id(&input.control)
        {
            match client.inspect(sandbox_id, &scope, &cancel).await {
                Ok(environment) => {
                    if let Err(error) = self.verify(&controller, &environment) {
                        return RpcReply::value(&self.finish_control(
                            &input.command_id,
                            None,
                            Some(error.to_string()),
                        )?);
                    }
                    let (_, lifecycle, epoch) = environment.sandbox().map_err(failed)?;
                    if !matches!(
                        input.control,
                        ScaffoldEnvironmentControl::Stop { .. } | ScaffoldEnvironmentControl::Start { .. }
                    ) && self.controller_retired(sandbox_id, &scope, epoch)?
                    {
                        return RpcReply::value(&self.finish_control(
                            &input.command_id,
                            None,
                            Some("Sandbox epoch recovery was retired by Stop".into()),
                        )?);
                    }
                    if let ScaffoldEnvironmentControl::Start {
                        expected_lifecycle_epoch,
                        ..
                    } = &input.control
                        && (!lifecycle.terminal() || epoch != Some(*expected_lifecycle_epoch))
                    {
                        return RpcReply::value(&self.finish_control(
                            &input.command_id,
                            None,
                            Some(
                                "Start requires the exact observed stopped or failed epoch; use Resume for a paused host"
                                    .into(),
                            ),
                        )?);
                    }
                    self.inner
                        .ledger
                        .claim(
                            &format!("{}:binding", input.command_id),
                            &serde_json::to_vec(&environment).map_err(failed)?,
                        )
                        .map_err(failed)?;
                    Some(environment)
                }
                Err(error) => {
                    return RpcReply::value(&self.record_control_error(&input.command_id, &error)?);
                }
            }
        } else {
            None
        };

        if let ScaffoldEnvironmentControl::Stop { sandbox_id, .. } = &input.control {
            self.retire_pending_controls(&input.command_id, sandbox_id, &scope)?;
        }

        let explicit_start = matches!(input.control, ScaffoldEnvironmentControl::Start { .. });
        let mut attachment: Option<Attachment> = None;

        let mut observed = match &input.control {
            ScaffoldEnvironmentControl::Inspect { sandbox_id, .. } => {
                match client.inspect(sandbox_id, &scope, &cancel).await {
                    Ok(environment) => {
                        if let Err(error) = self.verify(&controller, &environment) {
                            return RpcReply::value(&self.finish_control(
                                &input.command_id,
                                None,
                                Some(error.to_string()),
                            )?);
                        }
                        let result = control_result(&environment, None, &controller.subject);
                        return RpcReply::value(&self.finish_control(
                            &input.command_id,
                            Some(result),
                            None,
                        )?);
                    }
                    Err(error) => {
                        return RpcReply::value(
                            &self.record_control_error(&input.command_id, &error)?,
                        );
                    }
                }
            }
            ScaffoldEnvironmentControl::Create {
                name,
                source_ref,
                region,
                database_environment,
                agent_route,
                ..
            } => {
                let Some(region) = region.as_deref().or(self.inner.region.as_deref()) else {
                    return RpcReply::value(&self.finish_control(
                        &input.command_id,
                        None,
                        Some("No sandbox region is set for this Crew (crew-runtime.json's sandboxRegion).".into()),
                    )?);
                };
                let options = CreateOptions {
                    name: name.as_deref(),
                    source_ref: source_ref.as_deref(),
                    region: Some(region),
                    database_environment: *database_environment,
                };
                match client.create(&scope, options, agent_route, &cancel).await {
                    Ok(environment) => environment,
                    Err(error) => {
                        return RpcReply::value(
                            &self.record_control_error(&input.command_id, &error)?,
                        );
                    }
                }
            }
            ScaffoldEnvironmentControl::Pause { sandbox_id, .. } => {
                match client.pause(sandbox_id, &scope, &cancel).await {
                    Ok(environment) => environment,
                    Err(error) => {
                        return RpcReply::value(
                            &self.record_control_error(&input.command_id, &error)?,
                        );
                    }
                }
            }
            ScaffoldEnvironmentControl::Stop { sandbox_id, .. } => {
                match client.stop(sandbox_id, &scope, &cancel).await {
                    Ok(environment) => environment,
                    Err(error) => {
                        return RpcReply::value(
                            &self.record_control_error(&input.command_id, &error)?,
                        );
                    }
                }
            }
            ScaffoldEnvironmentControl::UpdateAgentRoute {
                sandbox_id,
                agent_route,
                ..
            } => match client.update_agent_route(sandbox_id, &scope, agent_route, &cancel).await {
                Ok(environment) => environment,
                Err(error) => {
                    return RpcReply::value(
                        &self.record_control_error(&input.command_id, &error)?,
                    );
                }
            },
            ScaffoldEnvironmentControl::Start {
                sandbox_id,
                expected_lifecycle_epoch,
                ..
            } => {
                let before_env = before
                    .as_ref()
                    .ok_or_else(|| denied("Start requires its prior epoch"))?;
                let started = match client
                    .start(sandbox_id, &scope, *expected_lifecycle_epoch, &cancel)
                    .await
                {
                    Ok(started) => started,
                    Err(error) => {
                        return RpcReply::value(
                            &self.record_control_error(&input.command_id, &error)?,
                        );
                    }
                };
                self.verify(&controller, &started).map_err(failed)?;
                validate_start_transition(before_env, &started)?;
                if !started
                    .unknown
                    .get("startTransition")
                    .and_then(|value| value.get("ownerSubject"))
                    .and_then(Value::as_str)
                    .is_some_and(|owner| owner.eq_ignore_ascii_case(&started.owner_principal))
                {
                    return Err(denied("Start transition belongs to another verified owner"));
                }
                self.inner
                    .ledger
                    .claim(
                        &format!("{}:start-response", input.command_id),
                        &serde_json::to_vec(&started).map_err(failed)?,
                    )
                    .map_err(failed)?;
                match self.inner.hosts.attach(sandbox_id, &scope, &cancel).await {
                    Ok((env, att)) => {
                        self.verify(&controller, &env).map_err(failed)?;
                        self.validate_started_epoch(&input.command_id, &env)?;
                        attachment = Some(att);
                        env
                    }
                    Err(error) => {
                        return RpcReply::value(&unknown_outcome(
                            &input.command_id,
                            &format!("Start was accepted but native attachment is unconfirmed: {error}"),
                        ));
                    }
                }
            }
            ScaffoldEnvironmentControl::Attach { sandbox_id, .. }
            | ScaffoldEnvironmentControl::Resume { sandbox_id, .. } => {
                let current = before
                    .clone()
                    .ok_or_else(|| denied("Sandbox state unavailable"))?;
                let (_, lifecycle, before_epoch) = current.sandbox().map_err(failed)?;
                if lifecycle.terminal() {
                    return RpcReply::value(&self.finish_control(
                        &input.command_id,
                        None,
                        Some(ScaffoldError::AttachRejected(lifecycle).to_string()),
                    )?);
                }
                let resume_requested =
                    matches!(input.control, ScaffoldEnvironmentControl::Resume { .. });
                if resume_requested || lifecycle == ScaffoldLifecycle::Paused {
                    match client.resume(sandbox_id, &scope, &cancel).await {
                        Ok(resumed) => {
                            self.verify(&controller, &resumed).map_err(failed)?;
                            let (resumed_id, _, resumed_epoch) = resumed.sandbox().map_err(failed)?;
                            if resumed_id != sandbox_id
                                || !resumed.owner_principal.eq_ignore_ascii_case(&current.owner_principal)
                                || resumed_epoch < before_epoch
                            {
                                return Err(failed("The sandbox answered as another while it resumed."));
                            }
                        }
                        Err(error) => {
                            return RpcReply::value(
                                &self.record_control_error(&input.command_id, &error)?,
                            );
                        }
                    }
                }
                match self.inner.hosts.attach(sandbox_id, &scope, &cancel).await {
                    Ok((env, att)) => {
                        attachment = Some(att);
                        env
                    }
                    Err(error) => {
                        return RpcReply::value(
                            &self.record_control_error(&input.command_id, &error)?,
                        );
                    }
                }
            }
            ScaffoldEnvironmentControl::HandoffOmpSession { .. } => unreachable!(),
        };

        if let Err(error) = self.verify(&controller, &observed) {
            return RpcReply::value(&self.finish_control(
                &input.command_id,
                None,
                Some(error.to_string()),
            )?);
        }
        if let Some(before_env) = before.as_ref() {
            validate_transition(before_env, &observed)?;
        }

        // Inspect authoritative state after mutating.
        let (sandbox_id, _, _) = observed.sandbox().map_err(failed)?;
        match client.inspect(sandbox_id, &scope, &cancel).await {
            Ok(fresh_env) => {
                self.verify(&controller, &fresh_env).map_err(failed)?;
                validate_transition(&observed, &fresh_env)?;
                if explicit_start {
                    self.validate_started_epoch(&input.command_id, &fresh_env)?;
                }
                observed = fresh_env;
            }
            Err(error) => {
                return RpcReply::value(&self.record_control_error(&input.command_id, &error)?);
            }
        }

        if matches!(
            input.control,
            ScaffoldEnvironmentControl::Attach { .. }
                | ScaffoldEnvironmentControl::Resume { .. }
                | ScaffoldEnvironmentControl::Start { .. }
        ) {
            return match self.inner.hosts.observe(&observed, &cancel).await {
                Ok(Some(mut confirmed_att)) => {
                    confirmed_att.run_id = attachment.and_then(|item| item.run_id);
                    let route = control_route(&input.control);
                    let result = control_result(&observed, Some(&confirmed_att), &controller.subject);
                    let outcome = self.finish_control(&input.command_id, Some(result), None)?;
                    self.publish_with_options(
                        &controller,
                        &observed,
                        route,
                        Some(&confirmed_att),
                        explicit_start,
                        explicit_start,
                    )?;
                    RpcReply::value(&outcome)
                }
                Ok(None) => RpcReply::value(&unknown_outcome(
                    &input.command_id,
                    "Native host authority is not yet confirmed for the observed lifecycle",
                )),
                Err(error) => RpcReply::value(&unknown_outcome(
                    &input.command_id,
                    &error.to_string(),
                )),
            };
        }

        if !operation_observed(&input.control, &observed) {
            return RpcReply::value(&unknown_outcome(
                &input.command_id,
                "Platform accepted the operation; outcome is not yet confirmed",
            ));
        }
        let route = control_route(&input.control);
        let result = control_result(&observed, None, &controller.subject);
        let outcome = self.finish_control(&input.command_id, Some(result), None)?;
        self.publish_with_options(&controller, &observed, route, None, false, false)?;
        RpcReply::value(&outcome)
    }

    fn controller_outcome_rpc(&self, params: &Value) -> Result<RpcReply, RpcError> {
        let controller = self.controller()?;
        let command_id = params
            .get("commandId")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| bad("Missing commandId"))?;
        let outcome = self.read_controller_outcome(command_id, &controller)?;
        RpcReply::value(&outcome)
    }

    async fn controller_reconcile(&self, params: &Value) -> Result<RpcReply, RpcError> {
        let controller = self.controller()?;
        let command_id = params
            .get("commandId")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| bad("Missing commandId"))?;
        let _gate = self.inner.gate.lock().await;
        let old = self.read_controller_outcome(command_id, &controller)?;
        let (request_bytes, _) = self
            .inner
            .ledger
            .get(command_id)
            .map_err(failed)?
            .ok_or_else(|| bad("Unknown Crew command"))?;
        let command: ControllerCommand = serde_json::from_slice(&request_bytes).map_err(failed)?;
        let route = control_route(&command.control);
        let explicit_start = matches!(command.control, ScaffoldEnvironmentControl::Start { .. });

        if old.status != "unknown" {
            if old.status == "confirmed"
                && let Some(result) = &old.result
            {
                self.publish_proto_result(&controller, result, route, explicit_start)?;
            }
            return RpcReply::value(&old);
        }

        let scope = scope_from_proto(control_scope(&command.control));
        let cancel = self.inner.stop.child_token();
        let client = self.inner.hosts.client();
        let environment = if let Some(sandbox_id) = control_sandbox_id(&command.control) {
            client.inspect(sandbox_id, &scope, &cancel).await.map_err(failed)?
        } else {
            let matches = client.list(&scope, &cancel).await.map_err(failed)?;
            let mut iter = matches.into_iter().filter(|env| env.scope == scope);
            let Some(env) = iter.next() else {
                return RpcReply::value(&old);
            };
            if iter.next().is_some() {
                return Err(denied(
                    "Multiple sandboxes match the command; explicit reconciliation required",
                ));
            }
            env
        };

        self.verify(&controller, &environment).map_err(failed)?;
        let (sandbox_id, lifecycle, epoch) = environment.sandbox().map_err(failed)?;
        if !matches!(
            command.control,
            ScaffoldEnvironmentControl::Stop { .. } | ScaffoldEnvironmentControl::Start { .. }
        ) && self.controller_retired(sandbox_id, &scope, epoch)?
        {
            return RpcReply::value(&self.finish_control(
                command_id,
                None,
                Some("Recovery retired by Stop".into()),
            )?);
        }

        if explicit_start {
            if self
                .inner
                .ledger
                .get(&format!("{command_id}:start-response"))
                .map_err(failed)?
                .is_none()
            {
                return RpcReply::value(&old);
            }
            self.validate_started_epoch(command_id, &environment)?;
        }

        if matches!(
            command.control,
            ScaffoldEnvironmentControl::Create { .. }
                | ScaffoldEnvironmentControl::Attach { .. }
                | ScaffoldEnvironmentControl::Resume { .. }
                | ScaffoldEnvironmentControl::Start { .. }
        ) && lifecycle.terminal()
        {
            return RpcReply::value(&self.finish_control(
                command_id,
                None,
                Some(format!(
                    "Creation/attachment/resume recovery retired because the sandbox is {lifecycle:?}; no command was replayed."
                )),
            )?);
        }

        if let Some((binding, _)) = self
            .inner
            .ledger
            .get(&format!("{command_id}:binding"))
            .map_err(failed)?
        {
            let before: SessionEnvironment = serde_json::from_slice(&binding).map_err(failed)?;
            validate_transition(&before, &environment)?;
        }

        if matches!(
            command.control,
            ScaffoldEnvironmentControl::Attach { .. }
                | ScaffoldEnvironmentControl::Resume { .. }
                | ScaffoldEnvironmentControl::Start { .. }
        ) {
            return match self.inner.hosts.observe(&environment, &cancel).await.map_err(failed)? {
                Some(attachment) => {
                    let result = control_result(&environment, Some(&attachment), &controller.subject);
                    let outcome = self.finish_control(command_id, Some(result), None)?;
                    self.publish_with_options(
                        &controller,
                        &environment,
                        route,
                        Some(&attachment),
                        explicit_start,
                        explicit_start,
                    )?;
                    RpcReply::value(&outcome)
                }
                None => RpcReply::value(&old),
            };
        }

        if !operation_observed(&command.control, &environment) {
            return RpcReply::value(&old);
        }

        let result = control_result(&environment, None, &controller.subject);
        let outcome = self.finish_control(command_id, Some(result), None)?;
        self.publish_with_options(&controller, &environment, route, None, false, false)?;
        RpcReply::value(&outcome)
    }

    async fn controller_resolve_link(&self, params: &Value) -> Result<RpcReply, RpcError> {
        #[derive(Deserialize)]
        struct Input {
            url: String,
        }
        let controller = self.controller()?;
        let input: Input = zeron_rpc::parse_params(params.clone())?;
        let directory = LINK_SCHEMES
            .iter()
            .find_map(|scheme| CrewSessionLink::parse_deep_link(&input.url, scheme));
        let sandbox = LINK_SCHEMES
            .iter()
            .find_map(|scheme| ScaffoldSessionLink::parse_deep_link(&input.url, scheme));
        let (project, deployment, session_id) = if let Some(link) = &directory {
            (
                link.project_id.as_str(),
                link.deployment_id
                    .as_deref()
                    .unwrap_or(controller.deployment.as_str()),
                link.session_id.as_str(),
            )
        } else if let Some(link) = &sandbox {
            (
                link.scope.project_id.as_str(),
                link.scope
                    .deployment_id
                    .as_deref()
                    .ok_or_else(|| denied("Session link belongs to another project or deployment"))?,
                link.scope.session_id.as_deref().unwrap_or_default(),
            )
        } else {
            return Err(denied("Invalid Crew session link"));
        };
        if project != controller.project || deployment != controller.deployment {
            return Err(denied("Session link belongs to another project or deployment"));
        }
        if !is_cloud_session_id(session_id) {
            return Err(denied("Invalid Crew session identity"));
        }

        let workspace = &self.inner.workspace;
        let mut synced = workspace.watch_registry_synced();
        let mut chats = workspace.watch_chats();
        let row = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if let Some(chat) = workspace.chat(session_id).map_err(failed)? {
                    return Ok(chat);
                }
                if workspace.registry_synced() {
                    let lookup = ScaffoldScope {
                        project_id: controller.project.clone(),
                        deployment_id: Some(controller.deployment.clone()),
                        session_id: Some(session_id.to_owned()),
                    };
                    let cancel = self.inner.stop.child_token();
                    let client = self.inner.hosts.client();
                    let environment = if let Some(link) = &sandbox {
                        client.inspect(&link.sandbox_id, &lookup, &cancel).await.map_err(failed)?
                    } else {
                        client
                            .list(&lookup, &cancel)
                            .await
                            .map_err(failed)?
                            .into_iter()
                            .next()
                            .ok_or_else(|| {
                                denied("Session is not in this isolated Crew registry; legacy sessions require explicit import")
                            })?
                    };
                    self.publish_with_options(&controller, &environment, None, None, false, false)?;
                    return workspace
                        .chat(session_id)
                        .map_err(failed)?
                        .ok_or_else(|| failed("Published Crew session was not found"));
                }
                tokio::select! {
                    changed = synced.changed() => changed.map_err(failed)?,
                    changed = chats.changed() => changed.map_err(failed)?,
                }
            }
        })
        .await
        .map_err(|_| denied("Session lookup is pending; retry after reconnect"))??;

        let metadata_json = workspace
            .crew_chat_metadata(session_id)
            .ok_or_else(|| denied("Session identity has not been verified by its host"))?;
        let metadata: CrewChatMetadata =
            serde_json::from_value(metadata_json).map_err(|_| denied("Session identity has not been verified by its host"))?;
        metadata.validate().map_err(denied)?;
        let expected_scope = CollaborationScope::new(
            controller.project.clone(),
            Some(controller.deployment.clone()),
            Some(session_id.to_owned()),
        );
        if metadata.owner_subject != controller.subject || metadata.scope != expected_scope {
            return Err(denied("Session link is not authorized in this profile"));
        }
        if let Some(link) = sandbox {
            let matches_sandbox = metadata.environment.as_ref().is_some_and(|env| {
                matches!(
                    &env.source,
                    zeron_proto::crew::SessionEnvironmentSource::Scaffold { sandbox_id, .. }
                        if sandbox_id == &link.sandbox_id
                )
            });
            if !matches_sandbox {
                return Err(denied("Session link names another sandbox"));
            }
        }
        RpcReply::value(&json!({ "chatId": row.id }))
    }

    fn read_controller_outcome(
        &self,
        command_id: &str,
        controller: &Controller,
    ) -> Result<ControlOutcome, RpcError> {
        let (request, outcome) = self
            .inner
            .ledger
            .get(command_id)
            .map_err(failed)?
            .ok_or_else(|| bad("Unknown Crew command"))?;
        let command: ControllerCommand = serde_json::from_slice(&request).map_err(failed)?;
        if command.principal_id != controller.subject {
            return Err(denied("Command belongs to another owner"));
        }
        let scope = control_scope(&command.control);
        if scope.project_id != controller.project
            || scope.deployment_id.as_deref() != Some(controller.deployment.as_str())
        {
            return Err(denied("Wrong Crew project, deployment, or session"));
        }
        match outcome {
            Some(bytes) => {
                let mut parsed: ControlOutcome = serde_json::from_slice(&bytes).map_err(failed)?;
                if let Some(result) = &mut parsed.result {
                    result.environment.owner_principal = controller.subject.clone();
                }
                Ok(parsed)
            }
            None => Ok(unknown_outcome(
                command_id,
                "Command delivery is pending or its outcome is unknown; reconcile without replay",
            )),
        }
    }

    fn finish_control(
        &self,
        command_id: &str,
        result: Option<ScaffoldEnvironmentControlResult>,
        error: Option<String>,
    ) -> Result<ControlOutcome, RpcError> {
        let outcome = ControlOutcome {
            command_id: command_id.to_owned(),
            status: if error.is_some() { "rejected" } else { "confirmed" }.to_owned(),
            result,
            error,
        };
        let bytes = serde_json::to_vec(&outcome).map_err(failed)?;
        self.inner.ledger.finish(command_id, &bytes).map_err(failed)?;
        Ok(outcome)
    }

    fn record_control_error(
        &self,
        command_id: &str,
        error: &ScaffoldError,
    ) -> Result<ControlOutcome, RpcError> {
        if terminal_control_error(error) {
            self.finish_control(command_id, None, Some(error.to_string()))
        } else {
            Ok(unknown_outcome(command_id, &error.to_string()))
        }
    }

    fn retire_pending_controls(
        &self,
        current_id: &str,
        target_sandbox: &str,
        target_scope: &ScaffoldScope,
    ) -> Result<(), RpcError> {
        for (id, request, outcome) in self.inner.ledger.all().map_err(failed)? {
            if id == current_id || outcome.is_some() {
                continue;
            }
            let Ok(command) = serde_json::from_slice::<ControllerCommand>(&request) else {
                continue;
            };
            let cmd_scope = scope_from_proto(control_scope(&command.control));
            if cmd_scope == *target_scope
                && control_sandbox_id(&command.control).is_none_or(|sbx| sbx == target_sandbox)
            {
                self.finish_control(&id, None, Some("Recovery retired by Stop".into()))?;
            }
        }
        Ok(())
    }

    fn controller_retired(
        &self,
        sandbox: &str,
        scope: &ScaffoldScope,
        epoch: Option<u64>,
    ) -> Result<bool, RpcError> {
        let commands = self.inner.ledger.all().map_err(failed)?;
        let explicitly_started = commands.iter().any(|(id, request, _)| {
            let Ok(command) = serde_json::from_slice::<ControllerCommand>(request) else {
                return false;
            };
            matches!(
                &command.control,
                ScaffoldEnvironmentControl::Start { sandbox_id, scope: started, .. }
                    if sandbox_id == sandbox && scope_from_proto(started) == *scope
            ) && self
                .inner
                .ledger
                .get(&format!("{id}:start-response"))
                .ok()
                .flatten()
                .and_then(|(bytes, _)| serde_json::from_slice::<SessionEnvironment>(&bytes).ok())
                .is_some_and(|env| {
                    env.sandbox().ok().and_then(|(_, _, ep)| ep) == epoch && epoch.is_some()
                })
        });
        for (id, request, outcome) in commands {
            let Ok(command) = serde_json::from_slice::<ControllerCommand>(&request) else {
                continue;
            };
            if let ScaffoldEnvironmentControl::Stop {
                sandbox_id,
                scope: stopped,
            } = &command.control
                && sandbox_id == sandbox
                && scope_from_proto(stopped) == *scope
            {
                let rejected = outcome
                    .as_deref()
                    .and_then(|bytes| serde_json::from_slice::<ControlOutcome>(bytes).ok())
                    .is_some_and(|outcome| outcome.status == "rejected");
                if rejected {
                    continue;
                }
                let stopped_epoch = self
                    .inner
                    .ledger
                    .get(&format!("{id}:binding"))
                    .map_err(failed)?
                    .and_then(|(bytes, _)| serde_json::from_slice::<SessionEnvironment>(&bytes).ok())
                    .and_then(|env| env.sandbox().ok().and_then(|(_, _, ep)| ep));
                if !(explicitly_started
                    && stopped_epoch.zip(epoch).is_some_and(|(old, new)| old < new))
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn validate_started_epoch(
        &self,
        command_id: &str,
        environment: &SessionEnvironment,
    ) -> Result<(), RpcError> {
        let (bytes, _) = self
            .inner
            .ledger
            .get(&format!("{command_id}:start-response"))
            .map_err(failed)?
            .ok_or_else(|| {
                denied("No verified Start response; a larger observed epoch is not authorization")
            })?;
        let started: SessionEnvironment = serde_json::from_slice(&bytes).map_err(failed)?;
        validate_transition(&started, environment)?;
        let started_epoch = started.sandbox().map_err(failed)?.2;
        let current_epoch = environment.sandbox().map_err(failed)?.2;
        if started_epoch.is_none() || started_epoch != current_epoch {
            return Err(denied("Start response was superseded by another epoch"));
        }
        Ok(())
    }

    fn publish_proto_result(
        &self,
        controller: &Controller,
        result: &ScaffoldEnvironmentControlResult,
        route: Option<&AgentRoute>,
        explicit_start: bool,
    ) -> Result<bool, RpcError> {
        let source = match &result.environment.source {
            zeron_proto::crew::SessionEnvironmentSource::Local => super::scaffold::EnvironmentSource::Local,
            zeron_proto::crew::SessionEnvironmentSource::Scaffold {
                sandbox_id,
                region,
                lifecycle,
                lifecycle_epoch,
                links,
            } => super::scaffold::EnvironmentSource::Scaffold {
                sandbox_id: sandbox_id.clone(),
                region: region.clone(),
                lifecycle: *lifecycle,
                lifecycle_epoch: *lifecycle_epoch,
                links: serde_json::to_value(links)
                    .ok()
                    .and_then(|value| value.as_object().cloned())
                    .unwrap_or_default(),
            },
        };
        let env = SessionEnvironment {
            source,
            name: result.environment.name.clone(),
            owner_principal: controller.email.clone(),
            scope: scope_from_proto(&result.environment.scope),
            source_ref: result.environment.source_ref.clone(),
            last_activity_at: result.environment.last_activity_at,
            database_environment: result.environment.database_environment,
            agent_route: result.environment.agent_route.clone(),
            unknown: result.environment.unknown.clone(),
            failure: result.environment.failure.clone(),
            crew_edge_origin: None,
        };
        let attachment = result.attached_device_id.as_ref().and_then(|device_id| {
            Some(Attachment {
                device_id: device_id.clone(),
                run_id: result.run_id.clone(),
                grant: result.control_grant.clone()?,
            })
        });
        self.publish_with_options(
            controller,
            &env,
            route,
            attachment.as_ref(),
            explicit_start,
            false,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use zeron_rpc::{RpcReply, StaticToken, TokenSource};
    use zeron_sync::DocsStore;

    use super::*;
    use crate::crew_cloud::scaffold::tests::{GRANT, SANDBOX, SESSION};
    use crate::workspace_host::{WorkspaceHost, WorkspaceHostConfig};

    fn val(reply: RpcReply) -> Value {
        match reply {
            RpcReply::Value(value) => value,
            RpcReply::Stream(_) => panic!("unexpected stream"),
        }
    }

    async fn serve(
        respond: impl Fn(&str, &Value) -> (u16, String) + Send + Sync + 'static,
    ) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let respond = Arc::new(respond);
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let respond = respond.clone();
                tokio::spawn(async move {
                    let mut bytes = Vec::new();
                    loop {
                        let mut chunk = [0_u8; 8192];
                        let read = stream.read(&mut chunk).await.unwrap_or(0);
                        if read == 0 {
                            break;
                        }
                        bytes.extend_from_slice(&chunk[..read]);
                        if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                            let length = String::from_utf8_lossy(&bytes[..end])
                                .lines()
                                .find_map(|line| {
                                    line.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .and_then(|v| v.trim().parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            if bytes.len() >= end + 4 + length {
                                break;
                            }
                        }
                    }
                    if bytes.is_empty() {
                        return;
                    }
                    let request = String::from_utf8(bytes).unwrap();
                    let body: Value = serde_json::from_str(
                        request.split_once("\r\n\r\n").map_or("", |(_, body)| body),
                    )
                    .unwrap_or(Value::Null);
                    let (status, answer) = respond(&request, &body);
                    let _ = stream
                        .write_all(
                            format!(
                                "HTTP/1.1 {status} Answer\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                                answer.len()
                            )
                            .as_bytes(),
                        )
                        .await;
                });
            }
        });
        origin
    }

    fn sandbox_json(
        status: &str,
        epoch: u64,
        agent_route: Option<Value>,
        database_environment: &str,
    ) -> Value {
        json!({
            "id": SANDBOX,
            "name": "Crew sandbox",
            "status": status,
            "lifecycleEpoch": epoch,
            "kind": "remote_code",
            "runtimeProfile": "comet_remote",
            "region": "region-a",
            "databaseEnvironment": database_environment,
            "ownerEmail": "alice@example.com",
            "createdAt": "2026-11-01T00:00:00Z",
            "updatedAt": "2026-11-01T00:00:00Z",
            "lastActivityAt": "2026-11-01T00:00:00Z",
            "cometRuntimeProfile": {
                "version": "scaffold.comet-runtime.v1",
                "projectId": "project-a",
                "deploymentId": "deployment-a",
                "sessionId": SESSION,
                "sandboxId": SANDBOX,
            },
            "agentRoute": agent_route,
        })
    }

    fn make_cloud(origin: &str) -> (Arc<CrewCloud>, WorkspaceHost, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("store")).unwrap();
        let store = Arc::new(DocsStore::open(&dir.path().join("store")).unwrap());
        let workspace = WorkspaceHost::open(
            store,
            WorkspaceHostConfig {
                device_id: "desktop".into(),
                device_name: "Desktop".into(),
                platform: "macos".into(),
                org_id: "project-a".into(),
                user_id: "alice@example.com".into(),
                edge: None,
                local_only: false,
            },
        )
        .unwrap();
        let tokens: Arc<dyn TokenSource> = Arc::new(StaticToken("sc_rc_token".into()));
        let client = crate::crew_cloud::scaffold::ScaffoldClient::new(origin, "project-a", tokens.clone()).unwrap();
        let grants = Arc::new(crate::crew_cloud::scaffold::EdgeDeviceJoinGrantClient::new(origin, tokens).unwrap());
        let hosts = crate::crew_cloud::scaffold::SandboxHosts::new(client, "https://edge.example", grants).unwrap();
        let ledger = crate::crew_cloud::ledger::Ledger::open(&dir.path().join("store")).unwrap();
        let cloud = Arc::new(CrewCloud::from_parts(
            crate::crew_cloud::Identity::Fixed(Controller {
                subject: "subject-alice".into(),
                email: "alice@example.com".into(),
                project: "project-a".into(),
                deployment: "deployment-a".into(),
            }),
            workspace.clone(),
            hosts,
            Some("region-a".into()),
            Some("deployment-a".into()),
            ledger,
        ));
        (cloud, workspace, dir)
    }

    #[tokio::test]
    async fn controller_lifecycle_idempotency_reconcile_and_start_tombstone() {
        let state = Arc::new(Mutex::new((
            "ready".to_owned(),
            1_u64,
            Some(json!({"provider": "anthropic", "model": "claude-opus-5", "fallback": "disabled", "routingMode": "automatic"})),
            "staging_snapshot".to_owned(),
        )));
        let create_calls = Arc::new(AtomicUsize::new(0));
        let start_calls = Arc::new(AtomicUsize::new(0));
        let st = state.clone();
        let cc = create_calls.clone();
        let sc = start_calls.clone();
        let origin = serve(move |request, body| {
            let line = request.lines().next().unwrap_or_default();
            let mut guard = st.lock().unwrap();
            if line.starts_with("POST /api/code-sandboxes ") {
                let n = cc.fetch_add(1, Ordering::SeqCst);
                guard.0 = "ready".into();
                guard.1 = 1;
                guard.3 = body["databaseEnvironment"].as_str().unwrap_or("local").to_owned();
                if n == 0 {
                    // Simulate transient 502 on first create so reconcile proves observation-only recovery.
                    return (502, r#"{"error":"bad_gateway"}"#.into());
                }
                (200, json!({"sandbox": sandbox_json(&guard.0, guard.1, guard.2.clone(), &guard.3)}).to_string())
            } else if line.starts_with("GET /api/code-sandboxes ") {
                (200, json!({"ok": true, "sandboxes": [sandbox_json(&guard.0, guard.1, guard.2.clone(), &guard.3)]}).to_string())
            } else if line.starts_with(&format!("GET /api/code-sandboxes/{SANDBOX} ")) {
                (200, json!({"sandbox": sandbox_json(&guard.0, guard.1, guard.2.clone(), &guard.3)}).to_string())
            } else if line.starts_with(&format!("POST /api/code-sandboxes/{SANDBOX}/pause ")) {
                guard.0 = "paused".into();
                (200, json!({"sandbox": sandbox_json(&guard.0, guard.1, guard.2.clone(), &guard.3)}).to_string())
            } else if line.starts_with(&format!("POST /api/code-sandboxes/{SANDBOX}/resume ")) {
                guard.0 = "ready".into();
                guard.1 += 1;
                (200, json!({"sandbox": sandbox_json(&guard.0, guard.1, guard.2.clone(), &guard.3)}).to_string())
            } else if line.starts_with(&format!("POST /api/code-sandboxes/{SANDBOX}/stop ")) {
                guard.0 = "stopped".into();
                (200, json!({"sandbox": sandbox_json(&guard.0, guard.1, guard.2.clone(), &guard.3)}).to_string())
            } else if line.starts_with(&format!("POST /api/code-sandboxes/{SANDBOX}/start ")) {
                sc.fetch_add(1, Ordering::SeqCst);
                let prev = guard.1;
                guard.0 = "ready".into();
                guard.1 = prev + 1;
                (200, json!({
                    "sandbox": sandbox_json(&guard.0, guard.1, guard.2.clone(), &guard.3),
                    "lifecycleTransition": {
                        "action": "start",
                        "previousLifecycleEpoch": prev,
                        "currentLifecycleEpoch": guard.1,
                        "logicalSessionId": SESSION,
                        "sandboxId": SANDBOX,
                        "projectId": "project-a",
                        "deploymentId": "deployment-a",
                        "ownerSubject": "alice@example.com",
                    }
                }).to_string())
            } else if line.starts_with(&format!("POST /api/code-sandboxes/{SANDBOX}/agent-route ")) {
                guard.2 = Some(body["agentRoute"].clone());
                (200, json!({"sandbox": sandbox_json(&guard.0, guard.1, guard.2.clone(), &guard.3)}).to_string())
            } else if line.starts_with(&format!("POST /api/code-sandboxes/{SANDBOX}/exec "))
                && body["argv"][5] == "scaffold-authority"
            {
                let dev = format!("comet-scaffold-{SANDBOX}-e{}", guard.1);
                let payload = json!({
                    "grantId": GRANT,
                    "expiresAt": crate::now_ms() + 3_600_000,
                    "principalSubject": "alice@example.com",
                    "scope": {"projectId": "project-a", "deploymentId": "deployment-a", "sessionId": SESSION},
                    "sandboxId": SANDBOX,
                    "deviceId": dev,
                    "lifecycleEpoch": guard.1,
                    "capabilities": crate::crew_cloud::scaffold::host_capabilities(),
                });
                (200, json!({"ok": true, "exitCode": 0, "stdout": payload.to_string()}).to_string())
            } else {
                (404, r#"{"error":"not_found"}"#.into())
            }
        })
        .await;

        let (cloud, workspace, _dir) = make_cloud(&origin);

        // crew.status
        let status = val(cloud.controller_rpc("crew.status", &json!({})).await.unwrap().unwrap());
        assert_eq!(status["role"], "local_controller");
        assert_eq!(status["principalId"], "subject-alice");
        assert_eq!(status["scope"], json!({"projectId": "project-a", "deploymentId": "deployment-a"}));

        // Create hits 502 -> status=unknown, then reconcile observes without replaying Create!
        let cmd_create = "cmd-create-1";
        let create_params = json!({
            "commandId": cmd_create,
            "control": {
                "operation": "create",
                "scope": {"projectId": "project-a", "deploymentId": "deployment-a", "sessionId": SESSION},
                "database_environment": "staging_snapshot",
                "agentRoute": {"provider": "anthropic", "model": "claude-opus-5", "fallback": "disabled", "routingMode": "automatic"}
            }
        });
        let first = val(cloud.controller_rpc("scaffold.control", &create_params).await.unwrap().unwrap());
        assert_eq!(first["status"], "unknown");
        assert_eq!(create_calls.load(Ordering::SeqCst), 1);

        let reconciled = val(cloud.controller_rpc("scaffold.reconcile", &json!({"commandId": cmd_create})).await.unwrap().unwrap());
        assert_eq!(reconciled["status"], "confirmed");
        assert_eq!(reconciled["result"]["environment"]["ownerPrincipal"], "subject-alice");
        assert_eq!(reconciled["result"]["environment"]["databaseEnvironment"], "staging_snapshot");
        assert_eq!(create_calls.load(Ordering::SeqCst), 1, "reconcile never replays create");

        // Conflicting commandId fails; identical replay returns stored confirmed outcome.
        let same = val(cloud.controller_rpc("scaffold.control", &create_params).await.unwrap().unwrap());
        assert_eq!(same["status"], "confirmed");
        assert_eq!(create_calls.load(Ordering::SeqCst), 1);
        let mut conflict = create_params.clone();
        conflict["control"]["database_environment"] = json!("local");
        assert!(cloud.controller_rpc("scaffold.control", &conflict).await.unwrap().is_err());

        // Pause -> Attach (auto-resumes to epoch 2!)
        let paused = val(cloud.controller_rpc("scaffold.control", &json!({
            "commandId": "cmd-pause",
            "control": {
                "operation": "pause",
                "sandbox_id": SANDBOX,
                "scope": {"projectId": "project-a", "deploymentId": "deployment-a", "sessionId": SESSION},
            }
        })).await.unwrap().unwrap());
        assert_eq!(paused["status"], "confirmed");
        assert_eq!(paused["result"]["environment"]["source"]["lifecycle"], "paused");

        let attached = val(cloud.controller_rpc("scaffold.control", &json!({
            "commandId": "cmd-attach",
            "control": {
                "operation": "attach",
                "sandbox_id": SANDBOX,
                "scope": {"projectId": "project-a", "deploymentId": "deployment-a", "sessionId": SESSION},
            }
        })).await.unwrap().unwrap());
        assert_eq!(attached["status"], "confirmed");
        assert_eq!(attached["result"]["attachedDeviceId"], format!("comet-scaffold-{SANDBOX}-e2"));

        // Update agent route
        let updated = val(cloud.controller_rpc("scaffold.control", &json!({
            "commandId": "cmd-route",
            "control": {
                "operation": "updateAgentRoute",
                "sandboxId": SANDBOX,
                "scope": {"projectId": "project-a", "deploymentId": "deployment-a", "sessionId": SESSION},
                "agentRoute": {"provider": "openai", "model": "gpt-6.1-sol", "fallback": "disabled", "routingMode": "automatic"}
            }
        })).await.unwrap().unwrap());
        assert_eq!(updated["status"], "confirmed");

        // Seed a native session id, then Stop and Start new epoch -> must tombstone harnessSessionId = ""!
        let mut seeded = workspace.chat(SESSION).unwrap().unwrap();
        seeded.harness_session_id = Some("old-omp-session".into());
        seeded.harness_session_cwd = Some("/workspace/ashler-platform".into());
        workspace.import_chat_row(&seeded).unwrap();

        let stopped = val(cloud.controller_rpc("scaffold.control", &json!({
            "commandId": "cmd-stop",
            "control": {
                "operation": "stop",
                "sandbox_id": SANDBOX,
                "scope": {"projectId": "project-a", "deploymentId": "deployment-a", "sessionId": SESSION},
            }
        })).await.unwrap().unwrap());
        assert_eq!(stopped["status"], "confirmed");

        // Stale epoch on Start is rejected.
        let stale_start = val(cloud.controller_rpc("scaffold.control", &json!({
            "commandId": "cmd-start-stale",
            "control": {
                "operation": "start",
                "sandbox_id": SANDBOX,
                "scope": {"projectId": "project-a", "deploymentId": "deployment-a", "sessionId": SESSION},
                "expectedLifecycleEpoch": 1
            }
        })).await.unwrap().unwrap());
        assert_eq!(stale_start["status"], "rejected");
        assert_eq!(start_calls.load(Ordering::SeqCst), 0);

        // Exact epoch Start advances to epoch 3 and tombstones harnessSessionId.
        let started = val(cloud.controller_rpc("scaffold.control", &json!({
            "commandId": "cmd-start-ok",
            "control": {
                "operation": "start",
                "sandbox_id": SANDBOX,
                "scope": {"projectId": "project-a", "deploymentId": "deployment-a", "sessionId": SESSION},
                "expectedLifecycleEpoch": 2
            }
        })).await.unwrap().unwrap());
        assert_eq!(started["status"], "confirmed");
        assert_eq!(started["result"]["attachedDeviceId"], format!("comet-scaffold-{SANDBOX}-e3"));
        let chat = workspace.chat(SESSION).unwrap().unwrap();
        assert_eq!(chat.device_id, format!("comet-scaffold-{SANDBOX}-e3"));
        assert_eq!(chat.harness_session_id.as_deref(), Some(""));
        assert_eq!(chat.harness_session_cwd, None);

        // scaffold.refresh rewrites ownerPrincipal to subject.
        let refreshed = val(cloud.controller_rpc("scaffold.refresh", &json!({
            "projectId": "project-a",
            "deploymentId": "deployment-a"
        })).await.unwrap().unwrap());
        assert_eq!(refreshed["environments"][0]["ownerPrincipal"], "subject-alice");
    }

    #[tokio::test]
    async fn resolve_link_discovers_cold_session_without_attaching_or_resuming() {
        let mut_calls = Arc::new(AtomicUsize::new(0));
        let mc = mut_calls.clone();
        let origin = serve(move |request, _| {
            let line = request.lines().next().unwrap_or_default();
            if line.starts_with(&format!("GET /api/code-sandboxes/{SANDBOX} ")) {
                (200, json!({"sandbox": sandbox_json("paused", 4, None, "local")}).to_string())
            } else if line.starts_with("GET /api/code-sandboxes ") {
                (200, json!({"ok": true, "sandboxes": [sandbox_json("paused", 4, None, "local")]}).to_string())
            } else {
                mc.fetch_add(1, Ordering::SeqCst);
                (500, r#"{"error":"must_not_mutate"}"#.into())
            }
        })
        .await;
        let (cloud, workspace, _dir) = make_cloud(&origin);
        assert!(workspace.chat(SESSION).unwrap().is_none());

        let resolved = val(cloud.controller_rpc(
            "ResolveCrewSessionLink",
            &json!({"url": format!("crew-zgx-canary://scaffold/project-a/deployment-a/{SESSION}/{SANDBOX}")}),
        ).await.unwrap().unwrap());
        assert_eq!(resolved, json!({"chatId": SESSION}));
        assert_eq!(mut_calls.load(Ordering::SeqCst), 0, "browse-only link resolution must not attach or resume");
        assert!(workspace.chat(SESSION).unwrap().is_some());

        // Wrong deployment is rejected.
        assert!(cloud.controller_rpc(
            "ResolveCrewSessionLink",
            &json!({"url": format!("comet-staging://session/project-a/{SESSION}?deploymentId=other")}),
        ).await.unwrap().is_err());
    }
}

