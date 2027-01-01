use aws_sdk_bedrockruntime::{config::Credentials, types as aws};
use futures::StreamExt;
use serde_json::{Value, json};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

use super::*;
use crate::{ContentBlock, ToolDefinition};
use aws::ConverseStreamOutput as Event;

const MODEL: &str = "us.anthropic.claude-haiku-4-5-20251001-v1:0";

fn test_provider(server: &MockServer) -> BedrockProvider {
    let config = Config::builder()
        .behavior_version_latest()
        .region(Region::new("us-east-1"))
        .credentials_provider(Credentials::new(
            "example-id",
            "example-secret",
            Some("example-session".into()),
            None,
            "fixture",
        ))
        .endpoint_url(server.uri())
        .build();
    BedrockProvider {
        name: "main".into(),
        model: MODEL.into(),
        client: Client::from_conf(config),
    }
}

fn request() -> LlmRequest {
    LlmRequest {
        model: String::new(),
        messages: vec![ChatMessage {
            role: ChatRole::User,
            content: MessagePart::Text("Lookup city".into()),
        }],
        system: Some("Use tools".into()),
        temperature: Some(0.0),
        max_tokens: Some(123),
        tools: vec![ToolDefinition {
            name: "lookup".into(),
            description: "Look up a city".into(),
            input_schema: json!({"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}),
        }],
    }
}

#[tokio::test]
async fn rejects_invalid_configuration_instead_of_using_ambient_credentials() {
    let config = LlmProviderConfig {
        provider: "bedrock".into(),
        model: Some(MODEL.into()),
        api_key: None,
        base_url: None,
        extra: [("region".into(), json!("us-east-1"))].into(),
    };
    for invalid in [
        LlmProviderConfig {
            model: None,
            ..config.clone()
        },
        LlmProviderConfig {
            api_key: Some("ignored".into()),
            ..config.clone()
        },
        LlmProviderConfig {
            base_url: Some("https://example.invalid".into()),
            ..config.clone()
        },
        LlmProviderConfig {
            extra: Default::default(),
            ..config.clone()
        },
        LlmProviderConfig {
            extra: [("region".into(), json!("us-east-1.example.org"))].into(),
            ..config
        },
    ] {
        assert!(matches!(
            BedrockProvider::new("main", &invalid).await,
            Err(Error::Config(_))
        ));
    }
}

#[tokio::test]
async fn signs_converse_and_preserves_tool_history() {
    let server = MockServer::start().await;
    let call = json!({"toolUseId":"call_1","name":"lookup","input":{"city":"Lima"}});
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "output":{"message":{"role":"assistant","content":[{"toolUse":call}]}},
            "stopReason":"tool_use", "usage":{"inputTokens":6,"outputTokens":5,"totalTokens":11}
        })))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "output":{"message":{"role":"assistant","content":[{"text":"Peru"}]}},
            "stopReason":"end_turn"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let provider = test_provider(&server);
    let mut request = request();
    let first = provider.complete(&request).await.unwrap();
    assert_eq!(first.model, MODEL);
    assert_eq!(first.stop_reason.as_deref(), Some("tool_use"));
    assert_eq!(first.usage.unwrap().output_tokens, 5);
    request.messages.push(ChatMessage {
        role: ChatRole::Assistant,
        content: MessagePart::Parts(first.content),
    });
    request.messages.push(ChatMessage {
        role: ChatRole::User,
        content: MessagePart::Parts(vec![ContentBlock::ToolResult {
            tool_use_id: "call_1".into(),
            content: "Peru".into(),
        }]),
    });
    let final_response = provider.complete(&request).await.unwrap();
    assert!(matches!(&final_response.content[0], ContentBlock::Text { text } if text == "Peru"));
    let requests = server.received_requests().await.unwrap();
    let req = &requests[1];
    assert_eq!(
        req.url.path(),
        "/model/us.anthropic.claude-haiku-4-5-20251001-v1%3A0/converse"
    );
    assert!(
        req.headers["authorization"]
            .to_str()
            .unwrap()
            .contains("/us-east-1/bedrock/aws4_request")
    );
    assert_eq!(req.headers["x-amz-security-token"], "example-session");
    let body = req.body_json::<Value>().unwrap();
    assert_eq!(body["system"][0]["text"], "Use tools");
    assert_eq!(body["inferenceConfig"]["temperature"], 0.0);
    assert_eq!(body["inferenceConfig"]["maxTokens"], 123);
    assert_eq!(
        body["toolConfig"]["tools"][0]["toolSpec"]["inputSchema"]["json"],
        request.tools[0].input_schema
    );
    assert_eq!(body["messages"][1]["content"][0]["toolUse"], call);
    assert_eq!(
        body["messages"][2]["content"][0]["toolResult"]["toolUseId"],
        "call_1"
    );
}

#[tokio::test]
async fn streaming_denial_is_an_error_event_without_a_second_inference() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(403)
                .insert_header("x-amzn-errortype", "AccessDeniedException")
                .set_body_json(json!({"message":"private details"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let provider = test_provider(&server);
    let mut req = request();
    req.model = "arn:aws:bedrock:us-east-1:123456789012:application-inference-profile/test".into();
    let mut stream = provider.stream_complete(&req).await.unwrap();
    let message = stream.next().await.unwrap().unwrap_err().to_string();
    assert!(message.contains("access denied"));
    assert!(!message.contains("private details"));
    assert!(stream.next().await.is_none());
    let requests = server.received_requests().await.unwrap();
    assert!(
        requests[0]
            .url
            .path()
            .ends_with("application-inference-profile%2Ftest/converse-stream")
    );
}

#[test]
fn preserves_inline_images_and_rejects_unsupported_content() {
    let mut req = request();
    req.messages[0].content = MessagePart::Parts(vec![ContentBlock::Image {
        url: "data:image/png;base64,AQID".into(),
    }]);
    let message = Request::try_from(&req).unwrap().messages.pop().unwrap();
    let image = message.content[0].as_image().unwrap();
    assert_eq!(image.format, aws::ImageFormat::Png);
    assert_eq!(
        image.source.as_ref().unwrap().as_bytes().unwrap().as_ref(),
        &[1, 2, 3]
    );
    req.messages[0].content = MessagePart::Parts(vec![ContentBlock::Image {
        url: "https://example.invalid/image.png".into(),
    }]);
    assert!(Request::try_from(&req).is_err());
}

fn start() -> response::Events {
    let mut state = response::Events::default();
    state
        .push(Event::MessageStart(
            aws::MessageStartEvent::builder()
                .role(aws::ConversationRole::Assistant)
                .build()
                .unwrap(),
        ))
        .unwrap();
    state
}

fn call(state: &mut response::Events, index: i32, id: &str, fragments: &[&str]) -> Result<()> {
    open_call(state, index, id, "lookup", fragments)?;
    close_call(state, index)
}

fn open_call(
    state: &mut response::Events,
    index: i32,
    id: &str,
    name: &str,
    fragments: &[&str],
) -> Result<()> {
    let tool = aws::ToolUseBlockStart::builder()
        .name(name)
        .tool_use_id(id)
        .build()
        .unwrap();
    state.push(Event::ContentBlockStart(
        aws::ContentBlockStartEvent::builder()
            .content_block_index(index)
            .start(aws::ContentBlockStart::ToolUse(tool))
            .build()
            .unwrap(),
    ))?;
    for fragment in fragments {
        let delta = aws::ToolUseBlockDelta::builder()
            .input(*fragment)
            .build()
            .unwrap();
        state.push(Event::ContentBlockDelta(
            aws::ContentBlockDeltaEvent::builder()
                .content_block_index(index)
                .delta(aws::ContentBlockDelta::ToolUse(delta))
                .build()
                .unwrap(),
        ))?;
    }
    Ok(())
}

fn close_call(state: &mut response::Events, index: i32) -> Result<()> {
    state.push(Event::ContentBlockStop(
        aws::ContentBlockStopEvent::builder()
            .content_block_index(index)
            .build()
            .unwrap(),
    ))
}

fn stop(reason: aws::StopReason) -> Event {
    Event::MessageStop(
        aws::MessageStopEvent::builder()
            .stop_reason(reason)
            .build()
            .unwrap(),
    )
}

fn metadata() -> Event {
    let usage = aws::TokenUsage::builder()
        .input_tokens(4)
        .output_tokens(2)
        .total_tokens(6)
        .build()
        .unwrap();
    Event::Metadata(
        aws::ConverseStreamMetadataEvent::builder()
            .usage(usage)
            .build(),
    )
}

#[test]
fn holds_tool_events_until_stop_and_trailing_usage() {
    let mut state = start();
    call(&mut state, 0, "a", &[r#"{"city":"#, r#""Lima"}"#]).unwrap();
    state.push(stop(aws::StopReason::ToolUse)).unwrap();
    assert!(state.pending.is_empty());
    state.push(metadata()).unwrap();
    state.finish().unwrap();
    assert!(
        matches!(state.pending.pop_front(), Some(StreamEvent::ToolUseStart { index:0,id,.. }) if id == "a")
    );
    assert!(
        matches!(state.pending.pop_front(), Some(StreamEvent::InputJsonDelta(data)) if data == r#"{"city":"Lima"}"#)
    );
    assert!(matches!(
        state.pending.pop_front(),
        Some(StreamEvent::ContentBlockStop { index: 0 })
    ));
    assert!(
        matches!(state.pending.pop_front(), Some(StreamEvent::MessageDelta { stop_reason:Some(reason),usage:Some(counts) }) if reason=="tool_use" && counts.input_tokens==4 && counts.output_tokens==2)
    );
    assert!(matches!(
        state.pending.pop_front(),
        Some(StreamEvent::MessageStop)
    ));
}

#[test]
fn parameterless_tool_accepts_an_empty_delta_but_never_malformed_json() {
    let mut state = start();
    call(&mut state, 0, "empty", &[""]).unwrap();
    state.push(stop(aws::StopReason::ToolUse)).unwrap();
    state.push(metadata()).unwrap();
    state.finish().unwrap();
    assert!(matches!(&state.pending[1], StreamEvent::InputJsonDelta(data) if data == "{}"));
    assert!(call(&mut start(), 0, "bad", &["{"]).is_err());
}

#[test]
fn rejects_partial_or_malformed_batches_before_releasing_any_call() {
    for (id, input) in [
        (" ", "{}"),
        ("b", "{"),
        ("b", "[]"),
        ("a", r#"{"city":"Lima"}"#),
    ] {
        let mut state = start();
        call(&mut state, 0, "a", &[r#"{"city":"Lima"}"#]).unwrap();
        assert!(call(&mut state, 1, id, &[input]).is_err());
        assert!(state.pending.is_empty());
    }
    let mut state = start();
    call(&mut state, 0, "a", &[r#"{"city":"Lima"}"#]).unwrap();
    assert!(state.finish().is_err());
    assert!(state.push(stop(aws::StopReason::MaxTokens)).is_err());
    assert!(state.pending.is_empty());
    assert!(start().push(stop(aws::StopReason::ToolUse)).is_err());
    let mut state = start();
    open_call(&mut state, 0, "a", "", &["{}"]).unwrap();
    assert!(close_call(&mut state, 0).is_err());
}

#[test]
fn streams_recoverable_tool_calls_unchanged_after_usage() {
    let mut state = start();
    call(&mut state, 0, "a", &[r#"{"city":42}"#]).unwrap();
    open_call(&mut state, 1, "b", "unknown", &["{}"]).unwrap();
    close_call(&mut state, 1).unwrap();
    state.push(stop(aws::StopReason::ToolUse)).unwrap();
    assert!(state.pending.is_empty());
    state.push(metadata()).unwrap();
    state.finish().unwrap();
    assert!(
        matches!(&state.pending[1], StreamEvent::InputJsonDelta(data) if data == r#"{"city":42}"#)
    );
    assert!(
        matches!(&state.pending[3], StreamEvent::ToolUseStart { id, name, .. } if id == "b" && name == "unknown")
    );
    assert!(matches!(&state.pending[4], StreamEvent::InputJsonDelta(data) if data == "{}"));
}

#[test]
fn rejects_eof_after_message_stop_before_releasing_tools() {
    let mut state = start();
    call(&mut state, 0, "a", &[r#"{"city":"Lima"}"#]).unwrap();
    state.push(stop(aws::StopReason::ToolUse)).unwrap();
    assert!(state.finish().is_err());
    assert!(state.pending.is_empty());
}

#[test]
fn interleaved_tools_are_emitted_once_in_index_order() {
    let mut state = start();
    open_call(&mut state, 0, "first", "lookup", &[r#"{"city":"Lima"}"#]).unwrap();
    open_call(&mut state, 1, "second", "lookup", &[r#"{"city":"Oslo"}"#]).unwrap();
    close_call(&mut state, 1).unwrap();
    close_call(&mut state, 0).unwrap();
    state.push(stop(aws::StopReason::ToolUse)).unwrap();
    state.push(metadata()).unwrap();
    state.finish().unwrap();
    let calls: Vec<_> = state
        .pending
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ToolUseStart { id, index, .. } => Some((*index, id.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(calls, [(0, "first"), (1, "second")]);
    assert!(
        matches!(&state.pending[1], StreamEvent::InputJsonDelta(value) if value.contains("Lima"))
    );
    assert!(
        matches!(&state.pending[4], StreamEvent::InputJsonDelta(value) if value.contains("Oslo"))
    );
}

#[test]
fn closed_tool_indices_cannot_be_reused() {
    let mut state = start();
    call(&mut state, 0, "a", &[r#"{"city":"Lima"}"#]).unwrap();
    assert!(open_call(&mut state, 0, "b", "lookup", &[]).is_err());
    assert!(state.pending.is_empty());
}

#[test]
fn omits_blank_text_next_to_assistant_tool_calls() {
    let mut request = request();
    request.messages.push(ChatMessage {
        role: ChatRole::Assistant,
        content: MessagePart::Parts(vec![
            ContentBlock::Text {
                text: String::new(),
            },
            ContentBlock::ToolUse {
                id: "call".into(),
                name: "lookup".into(),
                input: json!({"city":"Lima"}),
            },
        ]),
    });
    let messages = Request::try_from(&request).unwrap().messages;
    assert!(
        matches!(messages[1].content.as_slice(), [aws::ContentBlock::ToolUse(call)] if call.tool_use_id == "call")
    );
}

#[tokio::test]
async fn runtime_returns_tool_errors_to_bedrock_and_continues() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "output":{"message":{"role":"assistant","content":[
                {"toolUse":{"toolUseId":"a","name":"missing_tool","input":{}}},
                {"toolUse":{"toolUseId":"b","name":"file_read","input":{"path":42}}}
            ]}},
            "stopReason":"tool_use"
        })))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "output":{"message":{"role":"assistant","content":[{"text":"Which file?"}]}},
            "stopReason":"end_turn"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let mut runtime = crate::AgentRuntime::new();
    runtime.register_provider(std::sync::Arc::new(test_provider(&server)));
    runtime.register_tool(Box::new(crate::FileReadTool::new(None)));
    let reply = runtime
        .process_message("test", "Read it", &[])
        .await
        .unwrap();
    assert_eq!(reply, "Which file?");

    let requests = server.received_requests().await.unwrap();
    let body = requests[1].body_json::<Value>().unwrap();
    let results = &body["messages"][2]["content"];
    assert_eq!(results[0]["toolResult"]["toolUseId"], "a");
    assert_eq!(
        results[0]["toolResult"]["content"][0]["text"],
        "unknown tool: missing_tool"
    );
    assert_eq!(results[1]["toolResult"]["toolUseId"], "b");
    assert!(
        results[1]["toolResult"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("path")
    );
}

#[tokio::test]
async fn accepts_tool_calls_without_resolving_schema_references() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "output":{"message":{"role":"assistant","content":[
                {"toolUse":{"toolUseId":"a","name":"lookup","input":{"city":"Lima"}}}
            ]}},
            "stopReason":"tool_use"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let mut req = request();
    req.tools[0].input_schema = json!({"type":"object","$ref":"https://example.invalid/schema"});
    let response = test_provider(&server).complete(&req).await.unwrap();
    assert!(
        matches!(&response.content[0], ContentBlock::ToolUse { input, .. } if input["city"] == "Lima")
    );
}
