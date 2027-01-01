# Amazon Bedrock

Run Claude with the gateway's AWS identity. Bedrock is optional. The default
build keeps its existing providers and does not include the AWS SDK.

## Build and configure

From the repository root, run:

```sh
cargo build --locked -p opencrust --features bedrock
./target/debug/opencrust init
```

Select **Amazon Bedrock (AWS credentials)** in the manual provider list.
Enter the source region and the exact model or inference profile ID that
your account can invoke. The wizard saves the following fields in `config.yml`.
You can also edit the file directly and restart the gateway.

```yaml
llm:
  main:
    provider: bedrock
    region: us-east-1
    model: us.anthropic.claude-haiku-4-5-20251001-v1:0
```

This example uses a US cross-Region profile. Requests can be processed in
another US region. The configured model is the default. Authorized gateway
clients can request a different model for each message. Use the gateway's
IAM policy to limit which models they can invoke. Scope `bedrock:InvokeModel`
and `bedrock:InvokeModelWithResponseStream` to the chosen profile and its
destination models. See [AWS inference profile permissions](https://docs.aws.amazon.com/bedrock/latest/userguide/inference-profiles-prereq.html).

## Credentials

The [AWS SDK for Rust](https://docs.aws.amazon.com/sdk-for-rust/latest/dg/credproviders.html)
checks environment credentials, shared profiles, web identity and container
or instance roles. For example, start the gateway with `AWS_PROFILE` set
to an existing profile. Sign in separately if the profile uses IAM Identity
Center. To use a profile or role, clear conflicting access key variables
first. Include `AWS_SESSION_TOKEN` when exporting temporary credentials.

The configured region selects the Bedrock Runtime endpoint. The provider
signs requests with SigV4 and ignores Bedrock bearer keys and inference
endpoint overrides. Keep credentials out of the config file. Adding
`api_key`, `base_url` or extra provider settings prevents registration.

## Verify and use

```sh
./target/debug/opencrust doctor
./target/debug/opencrust start
```

`doctor` makes a billable Converse call with the message `ping` and a
one-token output limit. A successful check verifies the selected model's
non-streaming permission. Test streaming separately in a chat.

Authorized gateway clients can use a configured Bedrock alias. The web
API cannot create a new AWS-backed provider from the host's credentials.
Calls send the conversation, system prompt, tool definitions, tool results
and any inline images to AWS and incur inference charges.

The provider supports text, inline PNG, JPEG, GIF and WebP data URLs and
client-side tool calls on compatible Claude models. If Claude requests an
unknown tool or a tool rejects its arguments, the agent sends the error
back to Claude so it can correct the call.
The provider rejects malformed responses and releases streamed calls in
block order after the stop and usage events.
Remote image URLs, extended thinking, embeddings and automatic
model discovery are outside this provider's scope.
