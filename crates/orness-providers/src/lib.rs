pub mod mock;
pub mod ollama;
pub mod openai_compat;
pub mod registry;
pub mod thinking;

pub use mock::{MockProvider, MockResponse};
pub use ollama::{OllamaConfig, OllamaProvider};
pub use openai_compat::{OpenAiCompatConfig, OpenAiCompatKind, OpenAiCompatProvider};
pub use registry::build_provider;
pub use thinking::{StreamDelta, ThinkingStreamSplitter};
