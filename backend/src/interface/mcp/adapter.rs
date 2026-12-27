use crate::application::shared_objects::Audience;
use crate::db::DbPool;
use tracing::{debug, warn};

use super::protocol::{CallToolParams, CallToolResult, McpTool, ToolContent};
use crate::llm::tools::definitions::all_tool_definitions;
use crate::llm::tools::executor;
use crate::llm::tools::shared::SHARED_TOOLS;

/// Translates all unified AI function calling tool definitions into standard MCP tool schemas.
pub fn get_mcp_tools() -> Vec<McpTool> {
    all_tool_definitions()
        .into_iter()
        .map(|def| McpTool {
            name: def.function.name,
            description: Some(def.function.description),
            input_schema: def.function.parameters,
        })
        .collect()
}

use crate::domain::accounts::AccountId;

/// Executes an MCP tool call by delegating to the unified AI tool executor.
pub async fn call_mcp_tool(
    services: &crate::application::AppServices,
    pool: &DbPool,
    owner_id: &AccountId,
    params: CallToolParams,
) -> CallToolResult {
    debug!(
        "MCP tool call '{}' requested by owner '{}'",
        params.name, owner_id
    );
    let args_str = params
        .arguments
        .as_ref()
        .map(|v| v.to_string())
        .unwrap_or_else(|| "{}".to_string());

    // Use "mcp" as the synthetic room identifier so actions are tagged with an MCP origin
    // Only the owner of the token reads the result.
    let audience = Audience::Private;
    let result = executor::execute(
        services,
        pool,
        owner_id,
        "mcp",
        &audience,
        &params.name,
        &args_str,
    );
    match result.await {
        Ok(output) => CallToolResult {
            content: vec![ToolContent::Text { text: output }],
            is_error: Some(false),
        },
        Err(err) => {
            // The reason can name people in a shared room.
            if SHARED_TOOLS.contains(&params.name.as_str()) {
                warn!("MCP tool call '{}' failed", params.name);
            } else {
                warn!("MCP tool call '{}' failed: {}", params.name, err);
            }
            CallToolResult {
                content: vec![ToolContent::Text { text: err }],
                is_error: Some(true),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mcp_tools_conversion() {
        let tools = get_mcp_tools();
        assert!(!tools.is_empty(), "Expected non-empty MCP tool list");
        assert!(tools.iter().any(|t| t.name == "add_todo"));
        assert!(tools.iter().any(|t| t.name == "get_my_tasks"));
        assert!(tools.iter().any(|t| t.name == "record_finance_entry"));
        assert!(tools.iter().any(|t| t.name == "knowledge_get_note"));
    }
}
