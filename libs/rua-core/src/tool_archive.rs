use async_trait::async_trait;

use crate::{ChatAddress, Result};

/// One bounded slice of a Chat tool-call archive owned by the Device that
/// executed the call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatToolArchiveSlice {
    pub tool_name: String,
    pub content: String,
    pub total_lines: u64,
    pub total_bytes: u64,
}

/// Reads an archive by reference. Implementations may answer from the local
/// Device or route a bounded request to the Chat's executing Device.
#[async_trait]
pub trait ChatToolArchiveLoader: Send + Sync {
    async fn read_slice(
        &self,
        address: &ChatAddress,
        recall_key: &str,
        start_line: usize,
        end_line: usize,
        max_bytes: usize,
    ) -> Result<Option<ChatToolArchiveSlice>>;
}
