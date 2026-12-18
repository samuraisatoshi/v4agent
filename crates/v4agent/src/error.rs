use std::fmt;

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AgentErrorCode {
    ErrArchiveNotFound,
    ErrInvalidParams,
    ErrBudgetExceeded,
    ErrTicketInvalid,
    ErrTicketExpired,
    ErrInternal,
}

impl AgentErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ErrArchiveNotFound => "ERR_ARCHIVE_NOT_FOUND",
            Self::ErrInvalidParams => "ERR_INVALID_PARAMS",
            Self::ErrBudgetExceeded => "ERR_BUDGET_EXCEEDED",
            Self::ErrTicketInvalid => "ERR_TICKET_INVALID",
            Self::ErrTicketExpired => "ERR_TICKET_EXPIRED",
            Self::ErrInternal => "ERR_INTERNAL",
        }
    }

    pub fn jsonrpc_code(self) -> i32 {
        match self {
            Self::ErrArchiveNotFound => -32001,
            Self::ErrInvalidParams => -32602,
            Self::ErrBudgetExceeded => -32002,
            Self::ErrTicketInvalid => -32003,
            Self::ErrTicketExpired => -32004,
            Self::ErrInternal => -32603,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentError {
    pub code: AgentErrorCode,
    pub message: String,
}

impl AgentError {
    pub fn new(code: AgentErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for AgentError {}
