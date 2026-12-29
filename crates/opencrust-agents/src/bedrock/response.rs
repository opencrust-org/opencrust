use std::collections::{HashSet, VecDeque};

use aws_sdk_bedrockruntime::{operation::converse::ConverseOutput, types as aws};
use aws_smithy_types::{Document, Number};
use opencrust_common::Result;
use serde_json::Value;

use crate::{ContentBlock, LlmResponse, StreamEvent, ToolDefinition, providers::Usage};

use super::invalid;

fn usage(value: aws::TokenUsage) -> Result<Usage> {
    let count = |n: i32| n.try_into().map_err(|_| invalid("invalid token count"));
    Ok(Usage {
        input_tokens: count(value.input_tokens)?,
        output_tokens: count(value.output_tokens)?,
    })
}

fn json(doc: Document) -> Result<Value> {
    Ok(match doc {
        Document::Null => Value::Null,
        Document::Bool(b) => b.into(),
        Document::Number(Number::PosInt(n)) => n.into(),
        Document::Number(Number::NegInt(n)) => n.into(),
        Document::Number(Number::Float(n)) if n.is_finite() => n.into(),
        Document::Number(_) => return Err(invalid("non-finite tool argument")),
        Document::String(s) => s.into(),
        Document::Array(items) => Value::Array(items.into_iter().map(json).collect::<Result<_>>()?),
        Document::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(key, value)| Ok((key, json(value)?)))
                .collect::<Result<_>>()?,
        ),
    })
}

fn validate_call(
    tools: &[ToolDefinition],
    ids: &mut HashSet<String>,
    id: &str,
    name: &str,
    input: &Value,
) -> Result<()> {
    let tool = tools
        .iter()
        .find(|t| t.name == name)
        .ok_or_else(|| invalid("model requested an unknown tool"))?;
    if id.trim().is_empty() || !ids.insert(id.to_owned()) || !input.is_object() {
        return Err(invalid("invalid or duplicate tool call"));
    }
    if let Some(required) = tool.input_schema["required"].as_array()
        && required
            .iter()
            .any(|key| key.as_str().is_none_or(|k| input.get(k).is_none()))
    {
        return Err(invalid("tool call is missing required arguments"));
    }
    Ok(())
}

fn validate_stop(reason: &str, has_calls: bool) -> Result<()> {
    match reason {
        "tool_use" if has_calls => Ok(()),
        "end_turn" | "stop_sequence" | "max_tokens" if !has_calls => Ok(()),
        "guardrail_intervened" | "content_filtered" => Err(invalid("response was filtered")),
        "model_context_window_exceeded" => Err(invalid("context window exceeded")),
        _ => Err(invalid("incomplete response or unexpected stop reason")),
    }
}

pub(super) fn complete(
    model: &str,
    tools: &[ToolDefinition],
    output: ConverseOutput,
) -> Result<LlmResponse> {
    let Some(aws::ConverseOutput::Message(message)) = output.output else {
        return Err(invalid("missing response message"));
    };
    if message.role != aws::ConversationRole::Assistant {
        return Err(invalid("expected an assistant response"));
    }
    let mut content = Vec::new();
    let mut ids = HashSet::new();
    for block in message.content {
        content.push(match block {
            aws::ContentBlock::Text(text) => ContentBlock::Text { text },
            aws::ContentBlock::ToolUse(call) => {
                let input = json(call.input)?;
                validate_call(tools, &mut ids, &call.tool_use_id, &call.name, &input)?;
                ContentBlock::ToolUse {
                    id: call.tool_use_id,
                    name: call.name,
                    input,
                }
            }
            _ => return Err(invalid("unsupported response block")),
        });
    }
    let reason = output.stop_reason.as_str();
    validate_stop(reason, !ids.is_empty())?;
    if content.is_empty() && reason != "max_tokens" {
        return Err(invalid("empty response message"));
    }
    Ok(LlmResponse {
        model: model.into(),
        content,
        usage: output.usage.map(usage).transpose()?,
        stop_reason: Some(reason.into()),
    })
}

enum Block {
    Text,
    Tool {
        id: String,
        name: String,
        input: String,
    },
}

/// Emit text immediately. Keep tool calls private until the whole batch,
/// stop reason and trailing metadata have been checked.
#[derive(Default)]
pub(super) struct Events {
    tools: Vec<ToolDefinition>,
    started: bool,
    index: i32,
    current: Option<Block>,
    ids: HashSet<String>,
    calls: VecDeque<StreamEvent>,
    stop: Option<String>,
    usage: Option<Usage>,
    pub pending: VecDeque<StreamEvent>,
    pub finished: bool,
}

impl Events {
    pub fn new(tools: Vec<ToolDefinition>) -> Self {
        Self {
            tools,
            ..Self::default()
        }
    }

    pub fn push(&mut self, event: aws::ConverseStreamOutput) -> Result<()> {
        use aws::ConverseStreamOutput as Event;
        if !self.started {
            if !matches!(event, Event::MessageStart(start) if start.role == aws::ConversationRole::Assistant)
            {
                return Err(invalid("missing assistant message start"));
            }
            self.started = true;
            return Ok(());
        }
        if self.stop.is_some() {
            if let Event::Metadata(meta) = event
                && self.usage.is_none()
            {
                self.usage = meta.usage.map(usage).transpose()?;
                return Ok(());
            }
            return Err(invalid("unexpected event after message stop"));
        }
        match event {
            Event::ContentBlockStart(start)
                if start.content_block_index == self.index && self.current.is_none() =>
            {
                let Some(aws::ContentBlockStart::ToolUse(tool)) = start.start else {
                    return Err(invalid("unsupported block start"));
                };
                self.current = Some(Block::Tool {
                    id: tool.tool_use_id,
                    name: tool.name,
                    input: String::new(),
                });
            }
            Event::ContentBlockDelta(delta) if delta.content_block_index == self.index => {
                match (&mut self.current, delta.delta) {
                    (None | Some(Block::Text), Some(aws::ContentBlockDelta::Text(text))) => {
                        self.current = Some(Block::Text);
                        self.pending.push_back(StreamEvent::TextDelta(text));
                    }
                    (
                        Some(Block::Tool { input, .. }),
                        Some(aws::ContentBlockDelta::ToolUse(part)),
                    ) => {
                        input.push_str(&part.input);
                    }
                    _ => return Err(invalid("unexpected content delta")),
                }
            }
            Event::ContentBlockStop(end) if end.content_block_index == self.index => {
                let index = self.index as usize;
                match self.current.take() {
                    Some(Block::Text) => self
                        .pending
                        .push_back(StreamEvent::ContentBlockStop { index }),
                    Some(Block::Tool { id, name, input }) => {
                        // Claude can close a parameterless tool after a zero-byte
                        // delta. The normal required-argument check still applies.
                        let input = if input.is_empty() { "{}".into() } else { input };
                        let args = serde_json::from_str(&input)
                            .map_err(|_| invalid("invalid tool JSON"))?;
                        validate_call(&self.tools, &mut self.ids, &id, &name, &args)?;
                        self.calls.extend([
                            StreamEvent::ToolUseStart { index, id, name },
                            StreamEvent::InputJsonDelta(input),
                            StreamEvent::ContentBlockStop { index },
                        ]);
                    }
                    None => return Err(invalid("unexpected block stop")),
                }
                self.index += 1;
            }
            Event::MessageStop(stop) if self.current.is_none() => {
                let reason = stop.stop_reason.as_str();
                validate_stop(reason, !self.calls.is_empty())?;
                if self.index == 0 && reason != "max_tokens" {
                    return Err(invalid("empty streamed response"));
                }
                self.stop = Some(reason.into());
            }
            _ => return Err(invalid("unexpected event or content block index")),
        }
        Ok(())
    }

    pub fn finish(&mut self) -> Result<()> {
        if self.stop.is_none() {
            return Err(invalid("stream ended before message stop"));
        }
        self.pending.append(&mut self.calls);
        self.pending.push_back(StreamEvent::MessageDelta {
            stop_reason: self.stop.take(),
            usage: self.usage.take(),
        });
        self.pending.push_back(StreamEvent::MessageStop);
        self.finished = true;
        Ok(())
    }
}
