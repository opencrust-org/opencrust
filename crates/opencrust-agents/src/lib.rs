#[cfg(feature = "mcp")]
pub mod mcp;

pub mod a2a;
pub mod anthropic;
#[cfg(feature = "bedrock")]
pub mod bedrock;
pub mod embeddings;
pub mod ollama;
pub mod openai;
pub mod providers;
pub mod runtime;
pub mod skill_suggester;
pub mod tools;

pub use anthropic::AnthropicProvider;
#[cfg(feature = "bedrock")]
pub use bedrock::BedrockProvider;
pub use embeddings::{CohereEmbeddingProvider, EmbeddingProvider, OllamaEmbeddingProvider};
pub use ollama::OllamaProvider;
pub use openai::OpenAiProvider;
pub use providers::{
    ChatMessage, ChatRole, ContentBlock, LlmProvider, LlmRequest, LlmResponse, MessagePart,
    StreamEvent, ToolDefinition,
};
pub use runtime::AgentRuntime;
pub use skill_suggester::{SkillSuggestion, suggest_from_trajectories};
pub use tools::{
    BashTool, CancelHeartbeat, CreateSkillTool, DocSearchTool, FilePatchTool, FileReadTool,
    FileWriteTool, GoogleSearchTool, HandoffHandle, HandoffTool, ListDocumentsTool, ListHeartbeats,
    MemoryTool, OutboundMessage, ScheduleHeartbeat, SearchFilesTool, SendMessageHandle,
    SendMessageTool, Tool, ToolContext, ToolOutput, WebFetchTool, WebSearchTool,
};

#[cfg(feature = "mcp")]
pub use mcp::{McpManager, McpPromptInfo, McpResourceInfo, McpResourceTool, McpToolInfo};
