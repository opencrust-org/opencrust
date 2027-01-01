use aws_sdk_bedrockruntime::types as aws;
use aws_smithy_types::{Blob, Document};
use base64::Engine;
use opencrust_common::{Error, Result};
use serde_json::Value;

use crate::{ChatRole, ContentBlock, LlmRequest, MessagePart};

use super::invalid;

/// The same inputs go to Converse and ConverseStream.
pub(super) struct Request {
    pub messages: Vec<aws::Message>,
    pub system: Option<Vec<aws::SystemContentBlock>>,
    pub tools: Option<aws::ToolConfiguration>,
    pub inference: aws::InferenceConfiguration,
}

impl TryFrom<&LlmRequest> for Request {
    type Error = Error;

    fn try_from(request: &LlmRequest) -> Result<Self> {
        let mut system: Vec<_> = request
            .system
            .iter()
            .cloned()
            .map(aws::SystemContentBlock::Text)
            .collect();
        let mut messages = Vec::new();
        for message in &request.messages {
            let role = match message.role {
                ChatRole::System => {
                    match &message.content {
                        MessagePart::Text(text) => {
                            system.push(aws::SystemContentBlock::Text(text.clone()))
                        }
                        MessagePart::Parts(parts) => {
                            for part in parts {
                                let ContentBlock::Text { text } = part else {
                                    return Err(invalid("system messages must contain text"));
                                };
                                system.push(aws::SystemContentBlock::Text(text.clone()));
                            }
                        }
                    }
                    continue;
                }
                ChatRole::Assistant => aws::ConversationRole::Assistant,
                ChatRole::User | ChatRole::Tool => aws::ConversationRole::User,
            };
            let content = match &message.content {
                MessagePart::Text(_) if matches!(message.role, ChatRole::Tool) => {
                    return Err(invalid("a tool result requires its original tool ID"));
                }
                MessagePart::Text(text) => vec![aws::ContentBlock::Text(text.clone())],
                MessagePart::Parts(parts) => parts
                    .iter()
                    // Claude rejects empty text next to a valid tool call.
                    .filter(|part| !matches!(
                        (&message.role, part),
                        (ChatRole::Assistant, ContentBlock::Text { text }) if text.trim().is_empty()
                    ))
                    .map(|part| block(part, &message.role))
                    .collect::<Result<Vec<_>>>()?,
            };
            if content.is_empty() {
                return Err(invalid("empty message"));
            }
            messages.push(
                aws::Message::builder()
                    .role(role)
                    .set_content(Some(content))
                    .build()
                    .map_err(|_| invalid("invalid message"))?,
            );
        }

        let tools = if request.tools.is_empty() {
            None
        } else {
            let mut tools = aws::ToolConfiguration::builder();
            for tool in &request.tools {
                let spec = aws::ToolSpecification::builder()
                    .name(&tool.name)
                    .description(&tool.description)
                    .input_schema(aws::ToolInputSchema::Json(document(&tool.input_schema)))
                    .build()
                    .map_err(|_| invalid("invalid tool definition"))?;
                tools = tools.tools(aws::Tool::ToolSpec(spec));
            }
            Some(tools.build().map_err(|_| invalid("invalid tools"))?)
        };
        let max_tokens = i32::try_from(request.max_tokens.unwrap_or(4096))
            .map_err(|_| invalid("max_tokens is too large"))?;
        let inference = aws::InferenceConfiguration::builder()
            .max_tokens(max_tokens)
            .set_temperature(request.temperature.map(|t| t as f32))
            .build();
        Ok(Self {
            messages,
            system: (!system.is_empty()).then_some(system),
            tools,
            inference,
        })
    }
}

fn block(block: &ContentBlock, role: &ChatRole) -> Result<aws::ContentBlock> {
    use aws::ContentBlock as Part;
    match (role, block) {
        (ChatRole::User | ChatRole::Assistant, ContentBlock::Text { text }) => {
            Ok(Part::Text(text.clone()))
        }
        (ChatRole::Assistant, ContentBlock::ToolUse { id, name, input }) => {
            let tool = aws::ToolUseBlock::builder()
                .tool_use_id(id)
                .name(name)
                .input(document(input))
                .build()
                .map_err(|_| invalid("invalid tool call in history"))?;
            Ok(Part::ToolUse(tool))
        }
        (
            ChatRole::User | ChatRole::Tool,
            ContentBlock::ToolResult {
                tool_use_id,
                content,
            },
        ) => {
            let result = aws::ToolResultBlock::builder()
                .tool_use_id(tool_use_id)
                .content(aws::ToolResultContentBlock::Text(content.clone()))
                .build()
                .map_err(|_| invalid("invalid tool result in history"))?;
            Ok(Part::ToolResult(result))
        }
        (ChatRole::User, ContentBlock::Image { url }) => {
            let (format, data) = url
                .strip_prefix("data:image/")
                .and_then(|s| s.split_once(";base64,"))
                .ok_or_else(|| invalid("images must be inline data URLs"))?;
            if !matches!(format, "jpeg" | "png" | "gif" | "webp") {
                return Err(invalid("unsupported image format"));
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|_| invalid("invalid base64 image"))?;
            let image = aws::ImageBlock::builder()
                .format(aws::ImageFormat::from(format))
                .source(aws::ImageSource::Bytes(Blob::new(bytes)))
                .build()
                .map_err(|_| invalid("invalid image"))?;
            Ok(Part::Image(image))
        }
        _ => Err(invalid("content does not match its message role")),
    }
}

// Smithy's serde integration requires an unstable SDK build. Preserve signed,
// unsigned and fractional JSON numbers without routing integers through f64.
fn document(value: &Value) -> Document {
    match value {
        Value::Null => Document::Null,
        Value::Bool(b) => (*b).into(),
        Value::Number(n) => n
            .as_u64()
            .map(Document::from)
            .or_else(|| n.as_i64().map(Document::from))
            .unwrap_or_else(|| Document::from(n.as_f64().expect("JSON number"))),
        Value::String(s) => s.as_str().into(),
        Value::Array(items) => Document::Array(items.iter().map(document).collect()),
        Value::Object(fields) => Document::Object(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), document(v)))
                .collect(),
        ),
    }
}
