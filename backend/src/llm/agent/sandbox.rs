//! Tool sandboxing, whitelist enforcement, and sensitive action interception.

use crate::infrastructure::inference::llm::ToolDefinition;
use crate::llm::tools::shared::SHARED_TOOLS;

/// Default tools classified as sensitive requiring explicit human confirmation.
pub const DEFAULT_SENSITIVE_TOOLS: &[&str] = &[
    // Funds & Trades
    "buy_portfolio_holding",
    "sell_portfolio_holding",
    "withdraw_portfolio_cash",
    "deposit_portfolio_cash",
    "pay_recurring_bill",
    // Other people owe or are owed what these say
    "add_shared_expense",
    "undo_shared_change",
    // Irreversible deletions
    "delete_finance_entry",
    "delete_todo",
    "delete_recurring_bill",
    "delete_habit",
    "delete_bookmark",
    "delete_footprint",
    "delete_portfolio_price_alert",
    "cancel_portfolio_price_alert",
    // Silent changes an injected instruction could make. `update_todo` is
    // deliberately not listed: too common to confirm every time.
    "cancel_reminder",
    "update_my_settings",
];

/// Tools only a person in a conversation may use, whatever a whitelist says: a
/// run works on its own, so nobody has just asked about other people's lists.
pub const CHAT_ONLY_TOOLS: &[&str] = SHARED_TOOLS;

/// Checks if a tool name is allowed given an optional whitelist.
///
/// If `allowed_tools` is None or contains the wildcard `"*"`, all tools but
/// [`CHAT_ONLY_TOOLS`] are permitted.
pub fn is_tool_allowed(tool_name: &str, allowed_tools: Option<&[String]>) -> bool {
    if CHAT_ONLY_TOOLS.contains(&tool_name) {
        return false;
    }
    match allowed_tools {
        None => true,
        Some(tools) => tools.iter().any(|t| t == "*" || t == tool_name),
    }
}

/// Checks if a tool call requires human-in-the-loop approval before execution.
pub fn is_sensitive_tool(tool_name: &str, custom_sensitive: Option<&[String]>) -> bool {
    if DEFAULT_SENSITIVE_TOOLS.contains(&tool_name) {
        return true;
    }
    if let Some(custom) = custom_sensitive {
        return custom.iter().any(|t| t == tool_name);
    }
    false
}

/// Filters a list of tool definitions to only those permitted by the whitelist.
pub fn filter_tool_definitions(
    all_tools: &[ToolDefinition],
    allowed_tools: Option<&[String]>,
) -> Vec<ToolDefinition> {
    all_tools
        .iter()
        .filter(|tool| is_tool_allowed(&tool.function.name, allowed_tools))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitelist_allows_all_when_unspecified_or_wildcard() {
        assert!(is_tool_allowed("any_tool", None));
        assert!(is_tool_allowed("any_tool", Some(&["*".to_string()])));
    }

    #[test]
    fn whitelist_restricts_to_specified_tools() {
        let allowed = vec!["get_my_bookmarks".to_string(), "add_todo".to_string()];
        assert!(is_tool_allowed("get_my_bookmarks", Some(&allowed)));
        assert!(is_tool_allowed("add_todo", Some(&allowed)));
        assert!(!is_tool_allowed("buy_portfolio_holding", Some(&allowed)));
    }

    #[test]
    fn no_whitelist_opens_the_chat_only_tools() {
        let all = crate::llm::tools::ToolRegistry::get_tool_definitions();
        let everything = ["*".to_string()];
        let by_name = CHAT_ONLY_TOOLS
            .iter()
            .map(|t| t.to_string())
            .collect::<Vec<_>>();
        for allowed in [None, Some(&everything[..]), Some(&by_name[..])] {
            let seen = filter_tool_definitions(&all, allowed);
            for tool in CHAT_ONLY_TOOLS {
                assert!(!is_tool_allowed(tool, allowed), "{tool}");
                assert!(seen.iter().all(|t| t.function.name != *tool), "{tool}");
            }
        }
        let seen = filter_tool_definitions(&all, None);
        assert_eq!(seen.len(), all.len() - CHAT_ONLY_TOOLS.len());
    }

    #[test]
    fn sensitive_tools_intercepted() {
        assert!(is_sensitive_tool("buy_portfolio_holding", None));
        assert!(is_sensitive_tool("withdraw_portfolio_cash", None));
        assert!(is_sensitive_tool("delete_todo", None));
        assert!(is_sensitive_tool("cancel_portfolio_price_alert", None));
        assert!(is_sensitive_tool("delete_portfolio_price_alert", None));
        assert!(!is_sensitive_tool("get_my_tasks", None));
        // An injected quote could silence a reminder or rewrite settings.
        assert!(is_sensitive_tool("cancel_reminder", None));
        assert!(is_sensitive_tool("update_my_settings", None));
        // Too common to confirm every time; see HANDOFF.
        assert!(!is_sensitive_tool("update_todo", None));

        let custom = vec!["custom_risky_tool".to_string()];
        assert!(is_sensitive_tool("custom_risky_tool", Some(&custom)));
    }

    #[test]
    fn every_builtin_whitelist_names_registered_tools() {
        let registered: Vec<String> = crate::llm::tools::ToolRegistry::get_tool_definitions()
            .into_iter()
            .map(|t| t.function.name)
            .collect();
        for task in crate::domain::agent::ScheduledTaskRegistry::with_builtins().list() {
            let tools = task.allowed_tools();
            assert!(
                tools.is_some(),
                "task {} must define a tool whitelist",
                task.task_id()
            );
            for tool in tools.unwrap() {
                assert!(
                    registered.contains(&tool),
                    "task {} whitelists unknown tool {tool}",
                    task.task_id()
                );
            }
        }
    }
}
