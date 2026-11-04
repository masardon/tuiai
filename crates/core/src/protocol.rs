use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfirmCall {
    pub name: String,
    pub args: Value,
    pub summary: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    pub content: String,
    pub status: TodoStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    TurnStart,
    TextDelta {
        text: String,
    },
    ThinkingDelta {
        text: String,
    },
    ToolStart {
        id: u64,
        name: String,
        preview: String,
    },
    ToolResult {
        id: u64,
        ok: bool,
        name: String,
        result: String,
    },
    Notice {
        level: Level,
        message: String,
    },
    ConfirmRequired {
        id: u64,
        calls: Vec<ConfirmCall>,
    },
    Usage {
        input_tokens: u64,
        output_tokens: u64,
        model: String,
    },
    Changed {
        files: Vec<String>,
    },
    Todos {
        items: Vec<TodoItem>,
    },
    TurnEnd {
        ok: bool,
        reply: String,
    },
    Fatal {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfirmDecision {
    pub id: u64,
    pub approved: bool,
    pub always: bool,
}
