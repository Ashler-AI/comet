//! ACP form elicitations (`elicitation/create`, `mode: "form"`): an ACP agent
//! (such as Antigravity's `ask_question` tool) asking the person for input via
//! a JSON Schema form. Flat schemas of choices, yes/no, numbers, and short text
//! map onto Crew's shared [`UserInputQuestion`] card; unsupported modes (e.g.
//! `url`) or nested schemas are declined rather than throwing a JSON-RPC error.

use std::collections::HashSet;

use serde_json::{Map, Value, json};
use zeron_proto::{UserInputAnswer, UserInputQuestion};

enum Kind {
    Text,
    Number {
        integer: bool,
    },
    Boolean,
    /// One of `values`, shown as the matching `labels`.
    Choice {
        values: Vec<String>,
        labels: Vec<String>,
    },
    /// Any of `values`, shown as the matching `labels`.
    Choices {
        values: Vec<String>,
        labels: Vec<String>,
    },
}

struct Field {
    key: String,
    other_key: Option<String>,
    required: bool,
    kind: Kind,
    default: Option<Value>,
    question_id: String,
}

/// A parsed ACP form ready to present through Crew's input bridge;
/// [`Form::response`] encodes the person's answers back into the
/// `elicitation/create` JSON-RPC result.
pub(super) struct Form {
    fields: Vec<Field>,
    pub(super) questions: Vec<UserInputQuestion>,
    /// Empty-properties schema: a plain confirmation asked as Accept / Decline.
    confirm_id: Option<String>,
}

pub(super) fn decline() -> Value {
    json!({ "action": "decline" })
}

pub(super) fn cancel() -> Value {
    json!({ "action": "cancel" })
}

/// Parse an ACP `elicitation/create` request into a form Crew can ask.
/// Returns `None` for non-form modes or unsupported/nested schemas.
pub(super) fn form(params: &Value) -> Option<Form> {
    match params.get("mode").and_then(Value::as_str) {
        Some("form") | None => {}
        Some(_) => return None,
    }
    let schema = params.get("requestedSchema")?.as_object()?;
    let properties = match schema.get("properties") {
        Some(Value::Object(properties)) => properties,
        None | Some(Value::Null) => {
            return Some(confirm_form(params));
        }
        Some(_) => return None,
    };
    if properties.is_empty() {
        return Some(confirm_form(params));
    }

    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let header = header_from_params(params);
    let message = params
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();

    let ordered = ordered_properties(properties);
    let mut parsed = Vec::with_capacity(ordered.len());
    for (key, prop) in ordered {
        parsed.push((key, prop, kind(prop)?));
    }

    let mut folded_other = HashSet::new();
    for (key, _, field_kind) in &parsed {
        if matches!(field_kind, Kind::Choice { .. } | Kind::Choices { .. })
            && !required.contains(&key.as_str())
        {
            let candidate = format!("{key}_other");
            let has_optional_other = parsed
                .iter()
                .any(|(k, _, okind)| *k == &candidate && matches!(okind, Kind::Text))
                && !required.contains(&candidate.as_str());
            if has_optional_other {
                folded_other.insert(candidate);
            }
        }
    }

    let mut fields = Vec::new();
    let mut questions = Vec::new();
    for (index, (key, prop, field_kind)) in parsed
        .into_iter()
        .filter(|(key, _, _)| !folded_other.contains(*key))
        .enumerate()
    {
        let title = prop
            .get("title")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .unwrap_or(key);
        let description = prop
            .get("description")
            .and_then(Value::as_str)
            .filter(|d| !d.is_empty());
        let mut text = description.unwrap_or(title).to_owned();
        if index == 0 && !message.is_empty() && !is_boilerplate_message(message) && message != text
        {
            text = format!("{message}\n\n{text}");
        }
        let default = prop.get("default").filter(|d| !d.is_null()).cloned();
        let (options, multi_select) = match &field_kind {
            Kind::Boolean => (vec!["Yes".into(), "No".into()], false),
            Kind::Choice { labels, .. } => (labels.clone(), false),
            Kind::Choices { labels, .. } => (labels.clone(), true),
            Kind::Text | Kind::Number { .. } => (Vec::new(), false),
        };
        let is_required = required.contains(&key.as_str());
        let other_key =
            if matches!(field_kind, Kind::Choice { .. } | Kind::Choices { .. }) && !is_required {
                let candidate = format!("{key}_other");
                folded_other.contains(&candidate).then_some(candidate)
            } else {
                None
            };
        let question = UserInputQuestion {
            note: None,
            id: super::new_message_id(),
            header: header.clone(),
            question: text,
            options,
            prefill: match (&field_kind, &default) {
                (Kind::Text | Kind::Number { .. }, Some(Value::String(s))) => Some(s.clone()),
                (Kind::Number { .. }, Some(Value::Number(n))) => Some(n.to_string()),
                _ => None,
            },
            multiline: false,
            multi_select,
        };
        fields.push(Field {
            key: key.to_owned(),
            other_key,
            required: is_required,
            kind: field_kind,
            default,
            question_id: question.id.clone(),
        });
        questions.push(question);
    }

    Some(Form {
        fields,
        questions,
        confirm_id: None,
    })
}

fn confirm_form(params: &Value) -> Form {
    let message = params
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let question = UserInputQuestion {
        note: None,
        id: super::new_message_id(),
        header: header_from_params(params),
        question: if message.is_empty() {
            "Continue?".to_owned()
        } else {
            message.to_owned()
        },
        options: vec!["Accept".into(), "Decline".into()],
        prefill: None,
        multiline: false,
        multi_select: false,
    };
    Form {
        fields: Vec::new(),
        confirm_id: Some(question.id.clone()),
        questions: vec![question],
    }
}

fn header_from_params(params: &Value) -> String {
    params
        .get("serverName")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map_or_else(|| "Question".to_owned(), |server| format!("{server} asks"))
}

fn is_boilerplate_message(message: &str) -> bool {
    if message == "The agent has a question." {
        return true;
    }
    let Some(rest) = message.strip_prefix("The agent has ") else {
        return false;
    };
    let Some(digits) = rest.strip_suffix(" questions.") else {
        return false;
    };
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn numbered_question_key(key: &str) -> Option<(usize, bool)> {
    let rest = key.strip_prefix('q')?;
    let (digits, is_other) = match rest.strip_suffix("_other") {
        Some(digits) => (digits, true),
        None => (rest, false),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num = digits.parse::<usize>().ok()?;
    Some((num, is_other))
}

fn ordered_properties<'a>(properties: &'a Map<String, Value>) -> Vec<(&'a String, &'a Value)> {
    if !properties.is_empty()
        && properties
            .keys()
            .all(|k| numbered_question_key(k).is_some())
    {
        let mut keyed: Vec<_> = properties
            .iter()
            .map(|(k, v)| (numbered_question_key(k).expect("checked above"), k, v))
            .collect();
        keyed.sort_by_key(|(order, _, _)| *order);
        keyed.into_iter().map(|(_, k, v)| (k, v)).collect()
    } else {
        properties.iter().collect()
    }
}

fn options(field: &Value) -> Option<(Vec<String>, Vec<String>)> {
    if let Some(enum_val) = field.get("enum") {
        let values: Vec<String> = enum_val
            .as_array()?
            .iter()
            .map(|v| v.as_str().map(str::to_owned))
            .collect::<Option<_>>()?;
        let labels = field
            .get("enumNames")
            .and_then(Value::as_array)
            .and_then(|names| {
                names
                    .iter()
                    .map(|n| n.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
            })
            .filter(|names| names.len() == values.len())
            .unwrap_or_else(|| values.clone());
        return Some((values, labels));
    }
    let titled = field
        .get("oneOf")
        .or_else(|| field.get("anyOf"))?
        .as_array()?;
    titled
        .iter()
        .map(|option| {
            let value = option.get("const")?.as_str()?.to_owned();
            let label = option
                .get("title")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
                .unwrap_or(&value)
                .to_owned();
            Some((value, label))
        })
        .collect::<Option<Vec<_>>>()
        .map(|pairs| pairs.into_iter().unzip())
}

fn kind(field: &Value) -> Option<Kind> {
    Some(match field.get("type").and_then(Value::as_str)? {
        "boolean" => Kind::Boolean,
        "number" => Kind::Number { integer: false },
        "integer" => Kind::Number { integer: true },
        "string" => {
            if field.get("enum").is_some()
                || field.get("oneOf").is_some()
                || field.get("anyOf").is_some()
            {
                let (values, labels) = options(field)?;
                if values.is_empty() {
                    return None;
                }
                Kind::Choice { values, labels }
            } else {
                Kind::Text
            }
        }
        "array" => {
            let items = field.get("items")?;
            let (values, labels) = options(items)?;
            if values.is_empty() {
                return None;
            }
            Kind::Choices { values, labels }
        }
        _ => return None,
    })
}

fn match_option(labels: &[String], raw: &str) -> Option<usize> {
    labels
        .iter()
        .position(|l| l == raw)
        .or_else(|| labels.iter().position(|l| l.trim() == raw.trim()))
}

impl Form {
    /// Encode `answers` from Crew's input card into an ACP `elicitation/create`
    /// response (`accept` + `content`, `decline`, or `cancel`).
    pub(super) fn response(&self, answers: &[UserInputAnswer]) -> Value {
        if answers.is_empty() {
            return cancel();
        }
        let labels_for = |id: &str| -> Option<&[String]> {
            answers
                .iter()
                .find(|a| a.question_id == id)
                .map(|a| a.labels.as_slice())
        };
        if let Some(id) = &self.confirm_id {
            let accepted =
                labels_for(id).is_some_and(|l| l.iter().any(|l| l.eq_ignore_ascii_case("accept")));
            return if accepted {
                json!({ "action": "accept", "content": {} })
            } else {
                decline()
            };
        }

        let mut content = Map::new();
        for field in &self.fields {
            let raw_given: Vec<&str> = labels_for(&field.question_id)
                .unwrap_or_default()
                .iter()
                .map(String::as_str)
                .filter(|l| !l.trim().is_empty())
                .collect();
            let Some(first_raw) = raw_given.first().copied() else {
                if let Some(default) = &field.default {
                    content.insert(field.key.clone(), default.clone());
                } else if field.required {
                    return decline();
                }
                continue;
            };

            match &field.kind {
                Kind::Text => {
                    let joined = raw_given
                        .iter()
                        .map(|s| s.trim())
                        .collect::<Vec<_>>()
                        .join(", ");
                    content.insert(field.key.clone(), Value::String(joined));
                }
                Kind::Number { integer: true } => match first_raw.trim().parse::<i64>() {
                    Ok(n) => {
                        content.insert(field.key.clone(), Value::Number(n.into()));
                    }
                    Err(_) => return decline(),
                },
                Kind::Number { integer: false } => {
                    match first_raw
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .and_then(serde_json::Number::from_f64)
                    {
                        Some(n) => {
                            content.insert(field.key.clone(), Value::Number(n));
                        }
                        None => return decline(),
                    }
                }
                Kind::Boolean => {
                    let text = first_raw.trim();
                    content.insert(
                        field.key.clone(),
                        Value::Bool(
                            text.eq_ignore_ascii_case("yes") || text.eq_ignore_ascii_case("true"),
                        ),
                    );
                }
                Kind::Choice { values, labels } => {
                    if let Some(at) = match_option(labels, first_raw) {
                        content.insert(field.key.clone(), Value::String(values[at].clone()));
                    } else if let Some(other_key) = &field.other_key {
                        content.insert(
                            other_key.clone(),
                            Value::String(first_raw.trim().to_owned()),
                        );
                    } else {
                        return decline();
                    }
                }
                Kind::Choices { values, labels } => {
                    let mut matched = Vec::new();
                    let mut unmatched = Vec::new();
                    for raw in &raw_given {
                        if let Some(at) = match_option(labels, raw) {
                            matched.push(Value::String(values[at].clone()));
                        } else {
                            unmatched.push(raw.trim());
                        }
                    }
                    if !unmatched.is_empty() {
                        if let Some(other_key) = &field.other_key {
                            content.insert(other_key.clone(), Value::String(unmatched.join(", ")));
                        } else {
                            return decline();
                        }
                    }
                    if !matched.is_empty() {
                        content.insert(field.key.clone(), Value::Array(matched));
                    }
                }
            }
        }

        if !self.fields.is_empty() && content.is_empty() {
            return cancel();
        }
        json!({ "action": "accept", "content": content })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(form: &Form, labels: &[&[&str]]) -> Vec<UserInputAnswer> {
        form.questions
            .iter()
            .zip(labels)
            .map(|(q, l)| UserInputAnswer {
                question_id: q.id.clone(),
                labels: l.iter().map(|s| (*s).to_owned()).collect(),
            })
            .collect()
    }

    #[test]
    fn antigravity_multi_question_form_folds_other_and_maps_ids() {
        let params = json!({
            "sessionId": "s-1",
            "toolCallId": "tc-1",
            "mode": "form",
            "message": "The agent has 3 questions.",
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "q1": {
                        "type": "string",
                        "title": "Auto-ingest or require approval?",
                        "oneOf": [
                            { "const": "opt-auto", "title": "Auto-ingest matched emails" },
                            { "const": "opt-card", "title": "Approval-gated via workflow chat" }
                        ]
                    },
                    "q1_other": {
                        "type": "string",
                        "title": "Other",
                        "description": "Optional free-form answer to: Auto-ingest or require approval?"
                    },
                    "q2": {
                        "type": "array",
                        "title": "Which providers?",
                        "items": {
                            "anyOf": [
                                { "const": "prov-outlook", "title": "Outlook" },
                                { "const": "prov-gmail", "title": "Gmail" }
                            ]
                        }
                    },
                    "q2_other": {
                        "type": "string",
                        "title": "Other",
                        "description": "Optional free-form answer to: Which providers?"
                    },
                    "q3_other": {
                        "type": "string",
                        "title": "Any extra notes?"
                    }
                }
            }
        });

        let parsed = form(&params).expect("antigravity form");
        assert_eq!(parsed.questions.len(), 3);
        assert_eq!(parsed.questions[0].header, "Question");
        assert_eq!(
            parsed.questions[0].question,
            "Auto-ingest or require approval?"
        );
        assert_eq!(
            parsed.questions[0].options,
            vec![
                "Auto-ingest matched emails",
                "Approval-gated via workflow chat"
            ]
        );
        assert!(!parsed.questions[0].multi_select);

        assert_eq!(parsed.questions[1].question, "Which providers?");
        assert_eq!(parsed.questions[1].options, vec!["Outlook", "Gmail"]);
        assert!(parsed.questions[1].multi_select);

        assert_eq!(parsed.questions[2].question, "Any extra notes?");
        assert!(parsed.questions[2].options.is_empty());
        assert!(!parsed.questions[2].multi_select);

        // Selecting options + open-ended text writes const IDs and standalone q3_other.
        assert_eq!(
            parsed.response(&answer(
                &parsed,
                &[
                    &["Auto-ingest matched emails"],
                    &["Outlook", "Gmail"],
                    &["cap at 25"]
                ]
            )),
            json!({
                "action": "accept",
                "content": {
                    "q1": "opt-auto",
                    "q2": ["prov-outlook", "prov-gmail"],
                    "q3_other": "cap at 25"
                }
            })
        );

        // Typing custom text on folded single-select & mixed multi-select writes *_other keys.
        assert_eq!(
            parsed.response(&answer(
                &parsed,
                &[
                    &["Auto-ingest only with cap"],
                    &["Outlook", "IMAP"],
                    &["fast"]
                ]
            )),
            json!({
                "action": "accept",
                "content": {
                    "q1_other": "Auto-ingest only with cap",
                    "q2": ["prov-outlook"],
                    "q2_other": "IMAP",
                    "q3_other": "fast"
                }
            })
        );

        // Pure custom text on multi-select writes only q2_other without empty q2 array.
        assert_eq!(
            parsed.response(&answer(
                &parsed,
                &[&["Approval-gated via workflow chat"], &["Fastmail"], &[]]
            )),
            json!({
                "action": "accept",
                "content": {
                    "q1": "opt-card",
                    "q2_other": "Fastmail"
                }
            })
        );

        // Dismissed dialog cancels rather than declining.
        assert_eq!(parsed.response(&[]), cancel());
        assert_eq!(
            parsed.response(&answer(&parsed, &[&[], &[], &[]])),
            cancel()
        );
    }

    #[test]
    fn numbered_questions_sort_numerically_past_nine() {
        let mut props = Map::new();
        for n in 1..=10 {
            props.insert(
                format!("q{n}"),
                json!({
                    "type": "string",
                    "title": format!("Question {n}"),
                    "oneOf": [{ "const": format!("c{n}"), "title": format!("Opt {n}") }]
                }),
            );
            props.insert(
                format!("q{n}_other"),
                json!({ "type": "string", "title": "Other" }),
            );
        }
        let params = json!({
            "mode": "form",
            "message": "The agent has 10 questions.",
            "requestedSchema": { "type": "object", "properties": props }
        });
        let parsed = form(&params).expect("10 questions");
        let titles: Vec<&str> = parsed
            .questions
            .iter()
            .map(|q| q.question.as_str())
            .collect();
        let expected: Vec<String> = (1..=10).map(|n| format!("Question {n}")).collect();
        assert_eq!(titles, expected);
    }

    #[test]
    fn general_flat_forms_round_trip_typed_content_and_validate_required() {
        let params = json!({
            "serverName": "deploy",
            "mode": "form",
            "message": "Pick a target",
            "requestedSchema": {
                "type": "object",
                "required": ["env", "count"],
                "properties": {
                    "env": {
                        "type": "string",
                        "enum": ["prod", "dev"],
                        "enumNames": ["Production", "Development"]
                    },
                    "count": { "type": "integer", "title": "Replicas", "default": 2 },
                    "ratio": { "type": "number", "title": "Traffic ratio" },
                    "force": { "type": "boolean" },
                    "note": { "type": "string", "default": "none" }
                }
            }
        });
        let parsed = form(&params).expect("supported form");
        assert_eq!(parsed.questions.len(), 5);
        assert_eq!(parsed.questions[0].header, "deploy asks");
        // serde_json::Map sorts keys alphabetically: count, env, force, note, ratio.
        assert!(
            parsed.questions[0]
                .question
                .starts_with("Pick a target\n\n")
        );
        assert_eq!(parsed.questions[0].prefill.as_deref(), Some("2"));
        assert!(
            parsed.questions[1..]
                .iter()
                .all(|q| !q.question.contains("Pick a target"))
        );

        let by_key = |key: &str| {
            parsed
                .fields
                .iter()
                .position(|f| f.key == key)
                .map(|at| parsed.questions[at].id.clone())
                .unwrap()
        };
        let answers = vec![
            UserInputAnswer {
                question_id: by_key("env"),
                labels: vec!["Development".into()],
            },
            UserInputAnswer {
                question_id: by_key("count"),
                labels: vec![" 3 ".into()],
            },
            UserInputAnswer {
                question_id: by_key("ratio"),
                labels: vec!["0.5".into()],
            },
            UserInputAnswer {
                question_id: by_key("force"),
                labels: vec!["Yes".into()],
            },
        ];
        assert_eq!(
            parsed.response(&answers),
            json!({
                "action": "accept",
                "content": {
                    "count": 3,
                    "env": "dev",
                    "force": true,
                    "note": "none",
                    "ratio": 0.5
                }
            })
        );

        // Missing required field `env` declines.
        assert_eq!(parsed.response(&answers[1..]), decline());

        // Strict choice without *_other declines unknown text.
        let mut unknown_choice = answers.clone();
        unknown_choice[0].labels = vec!["staging".into()];
        assert_eq!(parsed.response(&unknown_choice), decline());

        // Invalid integer declines.
        let mut bad_int = answers.clone();
        bad_int[1].labels = vec!["three".into()];
        assert_eq!(parsed.response(&bad_int), decline());

        // Dismissed returns cancel.
        assert_eq!(parsed.response(&[]), cancel());
    }

    #[test]
    fn empty_forms_are_confirmations() {
        let parsed = form(&json!({
            "serverName": "s",
            "message": "Proceed?",
            "mode": "form",
            "requestedSchema": { "type": "object", "properties": {} }
        }))
        .expect("empty confirmation");
        assert_eq!(parsed.questions[0].header, "s asks");
        assert_eq!(parsed.questions[0].options, vec!["Accept", "Decline"]);
        assert_eq!(parsed.questions[0].question, "Proceed?");
        assert_eq!(
            parsed.response(&answer(&parsed, &[&["Accept"]])),
            json!({ "action": "accept", "content": {} })
        );
        assert_eq!(
            parsed.response(&answer(&parsed, &[&["Decline"]])),
            decline()
        );
        assert_eq!(parsed.response(&[]), cancel());
    }

    #[test]
    fn unsupported_modes_and_schemas_are_not_asked() {
        assert!(
            form(&json!({
                "mode": "url",
                "url": "https://example.com",
                "message": "Sign in",
                "elicitationId": "e1"
            }))
            .is_none()
        );
        assert!(
            form(&json!({
                "mode": "form",
                "message": "m",
                "requestedSchema": {
                    "type": "object",
                    "properties": { "nested": { "type": "object" } }
                }
            }))
            .is_none()
        );
        assert!(
            form(&json!({
                "mode": "form",
                "message": "m",
                "requestedSchema": {
                    "type": "object",
                    "properties": { "empty_choice": { "type": "string", "enum": [] } }
                }
            }))
            .is_none()
        );
    }
}
