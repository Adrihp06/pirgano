#[derive(Debug, Clone)]
pub struct Failure {
    pub code: String,
    pub message: String,
    pub exit_code: i32,
}

impl Failure {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            exit_code: 1,
        }
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self {
            code: "usage".into(),
            message: message.into(),
            exit_code: 2,
        }
    }

    pub fn missing_tool(name: &str) -> Self {
        Self {
            code: "missing_tool".into(),
            message: format!("{name} is not installed or not on PATH"),
            exit_code: 3,
        }
    }

    pub fn limit(message: impl Into<String>) -> Self {
        Self {
            code: "limit_exceeded".into(),
            message: message.into(),
            exit_code: 4,
        }
    }

    pub fn tool_failed(message: impl Into<String>) -> Self {
        Self {
            code: "tool_failed".into(),
            message: message.into(),
            exit_code: 5,
        }
    }

    pub fn tool_failed_code(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            exit_code: 5,
        }
    }

    pub fn interrupted_terminated() -> Self {
        Self::new("interrupted", "terminated")
    }

    pub fn interrupted() -> Self {
        Self::new("interrupted", "interrupted")
    }
}

pub type Result<T> = std::result::Result<T, Failure>;
