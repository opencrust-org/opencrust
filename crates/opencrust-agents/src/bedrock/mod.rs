//! Claude through Amazon Bedrock Runtime's Converse APIs.

mod request;
mod response;
#[cfg(test)]
mod tests;

use std::pin::Pin;
use std::time::Duration;

use async_trait::async_trait;
use aws_config::default_provider::credentials::DefaultCredentialsChain;
use aws_sdk_bedrockruntime::{
    Client, Config,
    config::Region,
    error::{ProvideErrorMetadata, SdkError},
};
use aws_smithy_types::timeout::TimeoutConfig;
use futures::{Stream, stream};
use opencrust_common::{Error, Result};
use opencrust_config::LlmProviderConfig;

use crate::{
    ChatMessage, ChatRole, LlmProvider, LlmRequest, LlmResponse, MessagePart, StreamEvent,
};
use request::Request;

/// An operator-configured Bedrock provider. Credentials are resolved lazily
/// through the AWS SDK's default chain and never stored in OpenCrust.
pub struct BedrockProvider {
    client: Client,
    model: String,
    name: String,
}

impl BedrockProvider {
    /// Create a provider for a named entry under `llm` in config.yml.
    pub async fn new(name: impl Into<String>, config: &LlmProviderConfig) -> Result<Self> {
        if config.api_key.is_some()
            || config.base_url.is_some()
            || config.extra.keys().any(|key| key != "region")
        {
            return Err(Error::Config(
                "configure only provider, region and model for Bedrock. Set credentials on the gateway".into(),
            ));
        }
        let model = config
            .model
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                Error::Config("Bedrock requires a model or inference profile ID".into())
            })?;
        let region = config
            .extra
            .get("region")
            .and_then(|v| v.as_str())
            .filter(|s| valid_region(s))
            .ok_or_else(|| Error::Config("Bedrock requires a region such as us-east-1".into()))?;
        let region = Region::new(region.to_owned());
        let credentials = DefaultCredentialsChain::builder()
            .region(region.clone())
            .build()
            .await;
        // Build from the chain alone to avoid inheriting an endpoint override
        // or a bearer token that could take precedence over the gateway role.
        let config = Config::builder()
            .behavior_version_latest()
            .region(region)
            .credentials_provider(credentials)
            .timeout_config(
                TimeoutConfig::builder()
                    .operation_timeout(Duration::from_secs(120))
                    .build(),
            )
            .build();
        Ok(Self {
            name: name.into(),
            model: model.into(),
            client: Client::from_conf(config),
        })
    }

    fn model<'a>(&'a self, request: &'a LlmRequest) -> &'a str {
        if request.model.is_empty() {
            &self.model
        } else {
            &request.model
        }
    }
}

/// Check the syntax of the region before saving it or resolving credentials.
pub fn valid_region(region: &str) -> bool {
    region.rsplit_once('-').is_some_and(|(area, number)| {
        area.contains('-')
            && area
                .split('-')
                .all(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase()))
            && !number.is_empty()
            && number.bytes().all(|b| b.is_ascii_digit())
    })
}

#[async_trait]
impl LlmProvider for BedrockProvider {
    fn provider_id(&self) -> &str {
        &self.name
    }

    fn configured_model(&self) -> Option<&str> {
        Some(&self.model)
    }

    async fn complete(&self, request: &LlmRequest) -> Result<LlmResponse> {
        let input = Request::try_from(request)?;
        let model = self.model(request);
        let result = self
            .client
            .converse()
            .model_id(model)
            .set_messages(Some(input.messages))
            .set_system(input.system)
            .set_tool_config(input.tools)
            .inference_config(input.inference)
            .send()
            .await
            .map_err(service_error)?;
        response::complete(model, result)
    }

    async fn stream_complete(
        &self,
        request: &LlmRequest,
    ) -> Result<Pin<Box<dyn Stream<Item = Result<StreamEvent>> + Send>>> {
        let input = Request::try_from(request)?;
        let result = self
            .client
            .converse_stream()
            .model_id(self.model(request))
            .set_messages(Some(input.messages))
            .set_system(input.system)
            .set_tool_config(input.tools)
            .inference_config(input.inference)
            .send()
            .await;
        // The runtime falls back to a second, non-streaming request if this
        // method returns Err. A failed inference must instead fail the stream.
        let output = match result {
            Ok(output) => output,
            Err(error) => {
                let error = service_error(error);
                return Ok(Box::pin(stream::once(async move { Err(error) })));
            }
        };
        let state = response::Events::default();
        let events = stream::try_unfold(
            (output.stream, state),
            |(mut receiver, mut state)| async move {
                loop {
                    if let Some(event) = state.pending.pop_front() {
                        return Ok(Some((event, (receiver, state))));
                    }
                    if state.finished {
                        return Ok(None);
                    }
                    match receiver.recv().await.map_err(service_error)? {
                        Some(event) => state.push(event)?,
                        None => state.finish()?,
                    }
                }
            },
        );
        Ok(Box::pin(events))
    }

    async fn health_check(&self) -> Result<bool> {
        let request = LlmRequest {
            model: self.model.clone(),
            system: None,
            messages: vec![ChatMessage {
                role: ChatRole::User,
                content: MessagePart::Text("ping".into()),
            }],
            tools: Vec::new(),
            max_tokens: Some(1),
            temperature: None,
        };
        match self.complete(&request).await {
            Ok(_) => Ok(true),
            Err(error) => {
                tracing::info!("Bedrock health check failed: {error}");
                Ok(false)
            }
        }
    }
}

fn invalid(message: &str) -> Error {
    Error::Agent(format!("Bedrock: {message}"))
}

// Keep request content, credentials and raw SDK debug output out of errors.
fn service_error<E: ProvideErrorMetadata, R>(error: SdkError<E, R>) -> Error {
    match error {
        SdkError::TimeoutError(_) => invalid("request timed out"),
        SdkError::DispatchFailure(err) => {
            tracing::debug!(
                timeout = err.is_timeout(),
                io = err.is_io(),
                user = err.is_user(),
                "Bedrock request dispatch failed"
            );
            invalid("connection failed, check AWS credentials and region")
        }
        SdkError::ConstructionFailure(_) => {
            invalid("could not prepare request, check AWS configuration")
        }
        SdkError::ServiceError(err) => {
            let code = err.err().code();
            tracing::debug!(aws_error_code = code, "Bedrock service error");
            invalid(match code {
                Some("AccessDeniedException") => {
                    "access denied, check model access and IAM permissions"
                }
                Some("ExpiredTokenException") => "AWS session expired",
                Some("ResourceNotFoundException" | "ValidationException") => {
                    "check model ID, region and supported request parameters"
                }
                Some("ThrottlingException") => "request throttled",
                Some("ServiceUnavailableException") => "service unavailable",
                _ => "inference failed",
            })
        }
        _ => invalid("could not read response"),
    }
}
