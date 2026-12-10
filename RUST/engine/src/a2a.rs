//! Native Rust A2A (Agent2Agent v1, `lf.a2a.v1`) protocol implementation.
//!
//! Tailored for Connect Code (`D:\0.Github\A2A` reference):
//! - Spec-aligned data structures (`AgentCard`, `AgentInterface`, `AgentSkill`, `Task`, `TaskState`,
//!   `Message`, `Part`, `Artifact`, JSON-RPC 2.0 + HTTP+JSON bindings)
//! - Thread-safe `A2aTaskStore` & persistent audit log (`logs/a2a-tasks.jsonl`)
//! - Async `A2aClient` (`discover_agent_card`, `send_message`, `get_task`, `cancel_task`, `verify_endpoint`)
//! - Pure Tokio loopback `A2aHttpServer` (`/.well-known/agent-card.json`, JSON-RPC `POST /`,
//!   HTTP+JSON `/message:send`, `/tasks/{id}`, `/tasks/{id}:cancel`)

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub const A2A_PROTOCOL_VERSION: &str = "1.0";
pub const WELL_KNOWN_AGENT_CARD_PATH: &str = "/.well-known/agent-card.json";
const MAX_HTTP_BODY_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_LOG_READ_LIMIT: usize = 40;
/// D-10(plan/14): 작업 로그가 이 크기를 넘으면 한 번 `.1` 로 돌린다(최근 1개만 유지).
const A2A_LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;
/// 최근 항목을 읽을 때 항목 하나에 잡는 바이트 상한(끝에서부터 이만큼×개수만 읽는다).
const A2A_LOG_BYTES_PER_ENTRY: u64 = 4096;

// ================================================================ Time & Utilities

/// Returns current UTC timestamp in RFC 3339 format (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    // Civil date from days since 1970-01-01 (Howard Hinnant algorithm).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

fn truncate_str_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &s[..end])
}

// ================================================================ A2A v1 Data Model

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskState {
    #[serde(rename = "TASK_STATE_UNSPECIFIED")]
    Unspecified,
    #[serde(rename = "TASK_STATE_SUBMITTED")]
    Submitted,
    #[serde(rename = "TASK_STATE_WORKING")]
    Working,
    #[serde(rename = "TASK_STATE_COMPLETED")]
    Completed,
    #[serde(rename = "TASK_STATE_FAILED")]
    Failed,
    #[serde(rename = "TASK_STATE_CANCELED")]
    Canceled,
    #[serde(rename = "TASK_STATE_INPUT_REQUIRED")]
    InputRequired,
    #[serde(rename = "TASK_STATE_REJECTED")]
    Rejected,
    #[serde(rename = "TASK_STATE_AUTH_REQUIRED")]
    AuthRequired,
}

impl Default for TaskState {
    fn default() -> Self {
        TaskState::Unspecified
    }
}

impl TaskState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            TaskState::Completed | TaskState::Failed | TaskState::Canceled | TaskState::Rejected
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TaskState::Unspecified => "TASK_STATE_UNSPECIFIED",
            TaskState::Submitted => "TASK_STATE_SUBMITTED",
            TaskState::Working => "TASK_STATE_WORKING",
            TaskState::Completed => "TASK_STATE_COMPLETED",
            TaskState::Failed => "TASK_STATE_FAILED",
            TaskState::Canceled => "TASK_STATE_CANCELED",
            TaskState::InputRequired => "TASK_STATE_INPUT_REQUIRED",
            TaskState::Rejected => "TASK_STATE_REJECTED",
            TaskState::AuthRequired => "TASK_STATE_AUTH_REQUIRED",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            TaskState::Unspecified => "unspecified",
            TaskState::Submitted => "submitted",
            TaskState::Working => "working",
            TaskState::Completed => "completed",
            TaskState::Failed => "failed",
            TaskState::Canceled => "canceled",
            TaskState::InputRequired => "input_required",
            TaskState::Rejected => "rejected",
            TaskState::AuthRequired => "auth_required",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    #[serde(rename = "ROLE_UNSPECIFIED")]
    Unspecified,
    #[serde(rename = "ROLE_USER", alias = "user")]
    User,
    #[serde(rename = "ROLE_AGENT", alias = "agent")]
    Agent,
}

impl Default for Role {
    fn default() -> Self {
        Role::User
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Part {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

impl Part {
    pub fn text(text: impl Into<String>) -> Self {
        Part {
            text: Some(text.into()),
            media_type: Some("text/plain".to_string()),
            ..Default::default()
        }
    }

    pub fn data(data: Value) -> Self {
        Part {
            data: Some(data),
            media_type: Some("application/json".to_string()),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Message {
    pub message_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub role: Role,
    pub parts: Vec<Part>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference_task_ids: Vec<String>,
}

impl Message {
    pub fn user_text(text: impl Into<String>, context_id: Option<String>) -> Self {
        Message {
            message_id: uuid::Uuid::new_v4().to_string(),
            context_id,
            task_id: None,
            role: Role::User,
            parts: vec![Part::text(text)],
            metadata: None,
            extensions: Vec::new(),
            reference_task_ids: Vec::new(),
        }
    }

    pub fn agent_text(
        text: impl Into<String>,
        task_id: Option<String>,
        context_id: Option<String>,
    ) -> Self {
        Message {
            message_id: uuid::Uuid::new_v4().to_string(),
            context_id,
            task_id,
            role: Role::Agent,
            parts: vec![Part::text(text)],
            metadata: None,
            extensions: Vec::new(),
            reference_task_ids: Vec::new(),
        }
    }

    pub fn extract_text(&self) -> String {
        self.parts
            .iter()
            .filter_map(|p| p.text.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Artifact {
    pub artifact_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub parts: Vec<Part>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
}

impl Artifact {
    pub fn text(name: impl Into<String>, text: impl Into<String>) -> Self {
        Artifact {
            artifact_id: uuid::Uuid::new_v4().to_string(),
            name: Some(name.into()),
            description: None,
            parts: vec![Part::text(text)],
            metadata: None,
            extensions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TaskStatus {
    pub state: TaskState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<Message>,
    pub timestamp: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub context_id: String,
    pub status: TaskStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<Artifact>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<Message>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

impl Task {
    /// Extracts primary agent text from artifacts first, then status message, then last agent history message.
    pub fn extract_output_text(&self) -> String {
        let from_artifacts: Vec<String> = self
            .artifacts
            .iter()
            .flat_map(|a| a.parts.iter())
            .filter_map(|p| p.text.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
        if !from_artifacts.is_empty() {
            return from_artifacts.join("\n\n");
        }
        if let Some(ref msg) = self.status.message {
            let txt = msg.extract_text();
            if !txt.is_empty() {
                return txt;
            }
        }
        for msg in self.history.iter().rev() {
            if msg.role == Role::Agent {
                let txt = msg.extract_text();
                if !txt.is_empty() {
                    return txt;
                }
            }
        }
        String::new()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentInterface {
    pub url: String,
    pub protocol_binding: String, // "JSONRPC" | "HTTP+JSON" | "GRPC"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    pub protocol_version: String, // e.g. "1.0"
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentProvider {
    pub organization: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentCapabilities {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub streaming: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub push_notifications: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extended_agent_card: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentSkill {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_modes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_modes: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentCard {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub supported_interfaces: Vec<AgentInterface>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<AgentProvider>,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub documentation_url: Option<String>,
    pub capabilities: AgentCapabilities,
    #[serde(default)]
    pub default_input_modes: Vec<String>,
    #[serde(default)]
    pub default_output_modes: Vec<String>,
    #[serde(default)]
    pub skills: Vec<AgentSkill>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SendMessageConfiguration {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepted_output_modes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_length: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub return_immediately: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SendMessageRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    pub message: Message,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configuration: Option<SendMessageConfiguration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SendMessageResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<Task>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<Message>,
}

impl SendMessageResponse {
    pub fn from_task(task: Task) -> Self {
        SendMessageResponse {
            task: Some(task),
            message: None,
        }
    }

    pub fn from_message(msg: Message) -> Self {
        SendMessageResponse {
            task: None,
            message: Some(msg),
        }
    }

    pub fn task_id(&self) -> Option<&str> {
        self.task
            .as_ref()
            .map(|t| t.id.as_str())
            .or_else(|| self.message.as_ref().and_then(|m| m.task_id.as_deref()))
    }

    pub fn task_state(&self) -> TaskState {
        if let Some(ref t) = self.task {
            return t.status.state;
        }
        if self.message.is_some() {
            return TaskState::Completed;
        }
        TaskState::Unspecified
    }

    pub fn extract_output_text(&self) -> String {
        if let Some(ref t) = self.task {
            return t.extract_output_text();
        }
        if let Some(ref m) = self.message {
            return m.extract_text();
        }
        String::new()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GetTaskRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_length: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ListTasksRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<TaskState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_size: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_artifacts: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ListTasksResponse {
    pub tasks: Vec<Task>,
    pub next_page_token: String,
    pub page_size: i32,
    pub total_size: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CancelTaskRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

// ================================================================ Task Store & Audit Log

#[derive(Clone, Default)]
pub struct A2aTaskStore {
    inner: Arc<Mutex<TaskStoreState>>,
}

#[derive(Default)]
struct TaskStoreState {
    tasks: HashMap<String, Task>,
    order: Vec<String>,
}

impl A2aTaskStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create_task(
        &self,
        task_id: Option<&str>,
        context_id: Option<&str>,
        initial_msg: Message,
        metadata: Option<Value>,
    ) -> Task {
        let id = task_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let ctx_id = context_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| initial_msg.context_id.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut msg = initial_msg;
        msg.task_id = Some(id.clone());
        msg.context_id = Some(ctx_id.clone());

        let task = Task {
            id: id.clone(),
            context_id: ctx_id,
            status: TaskStatus {
                state: TaskState::Submitted,
                message: Some(msg.clone()),
                timestamp: now_rfc3339(),
            },
            artifacts: Vec::new(),
            history: vec![msg],
            metadata,
        };

        if let Ok(mut guard) = self.inner.lock() {
            const MAX_STORED_TASKS: usize = 500;
            if !guard.tasks.contains_key(&id) {
                guard.order.push(id.clone());
            }
            guard.tasks.insert(id, task.clone());
            // REL-M03: 장기 실행 중 A2aTaskStore 메모리 무한 증가를 막는다.
            while guard.order.len() > MAX_STORED_TASKS {
                let oldest = guard.order.remove(0);
                guard.tasks.remove(&oldest);
            }
        }
        task
    }

    pub fn update_status(
        &self,
        task_id: &str,
        state: TaskState,
        agent_text: Option<&str>,
    ) -> Option<Task> {
        let mut guard = self.inner.lock().ok()?;
        let task = guard.tasks.get_mut(task_id)?;
        // REL-M03: 이미 사용자가 취소한 태스크를 늦은 완료 응답으로 덮어쓰지 않는다.
        if task.status.state == TaskState::Canceled && state != TaskState::Canceled {
            return Some(task.clone());
        }
        let status_msg = agent_text.map(|t| {
            let msg = Message::agent_text(t, Some(task.id.clone()), Some(task.context_id.clone()));
            task.history.push(msg.clone());
            msg
        });
        task.status = TaskStatus {
            state,
            message: status_msg,
            timestamp: now_rfc3339(),
        };
        Some(task.clone())
    }

    pub fn add_artifact(&self, task_id: &str, artifact: Artifact) -> Option<Task> {
        let mut guard = self.inner.lock().ok()?;
        let task = guard.tasks.get_mut(task_id)?;
        task.artifacts.push(artifact);
        Some(task.clone())
    }

    pub fn get_task(&self, task_id: &str, history_length: Option<i32>) -> Option<Task> {
        let guard = self.inner.lock().ok()?;
        let mut task = guard.tasks.get(task_id)?.clone();
        if let Some(limit) = history_length {
            let keep = limit.max(0) as usize;
            if task.history.len() > keep {
                let start = task.history.len() - keep;
                task.history = task.history.split_off(start);
            }
        }
        Some(task)
    }

    pub fn list_tasks(&self, req: &ListTasksRequest) -> ListTasksResponse {
        let guard = match self.inner.lock() {
            Ok(g) => g,
            Err(_) => {
                return ListTasksResponse {
                    tasks: Vec::new(),
                    next_page_token: String::new(),
                    page_size: 50,
                    total_size: 0,
                }
            }
        };
        let include_artifacts = req.include_artifacts.unwrap_or(false);
        let page_size = req.page_size.unwrap_or(50).clamp(1, 100) as usize;
        let mut matched: Vec<Task> = guard
            .order
            .iter()
            .rev()
            .filter_map(|id| guard.tasks.get(id))
            .filter(|t| {
                req.context_id
                    .as_deref()
                    .filter(|c| !c.is_empty())
                    .map(|c| t.context_id == c)
                    .unwrap_or(true)
            })
            .filter(|t| {
                req.status
                    .filter(|s| *s != TaskState::Unspecified)
                    .map(|s| t.status.state == s)
                    .unwrap_or(true)
            })
            .cloned()
            .collect();
        let total_size = matched.len() as i32;
        matched.truncate(page_size);
        for t in &mut matched {
            if !include_artifacts {
                t.artifacts.clear();
            }
            if let Some(limit) = req.page_size.and(None::<usize>) {
                let _ = limit;
            }
        }
        ListTasksResponse {
            tasks: matched,
            next_page_token: String::new(),
            page_size: page_size as i32,
            total_size,
        }
    }

    pub fn cancel_task(&self, task_id: &str) -> Result<Task, String> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| "Task store mutex poisoned".to_string())?;
        let task = guard
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| format!("Task '{task_id}' not found"))?;
        if task.status.state.is_terminal() {
            return Err(format!(
                "Task '{task_id}' is already in terminal state {}",
                task.status.state.as_str()
            ));
        }
        let msg = Message::agent_text(
            "Task canceled",
            Some(task.id.clone()),
            Some(task.context_id.clone()),
        );
        task.history.push(msg.clone());
        task.status = TaskStatus {
            state: TaskState::Canceled,
            message: Some(msg),
            timestamp: now_rfc3339(),
        };
        Ok(task.clone())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct A2aTaskLogEntry {
    pub task_id: String,
    pub context_id: String,
    pub from_agent: String,
    pub to_agent: String,
    pub to_name: String,
    pub stage: String,
    pub transport: String, // "a2a_local" | "a2a_remote" | "verify" | "discover"
    pub state: String,
    pub ok: bool,
    pub latency_ms: u64,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub timestamp: String,
}

fn default_a2a_log_path() -> Option<PathBuf> {
    if cfg!(test) {
        let has_log_override = std::env::var(crate::session::LOG_DIR_VAR)
            .ok()
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
        let has_data_override = std::env::var(crate::session::DATA_DIR_VAR)
            .ok()
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
        if !has_log_override && !has_data_override {
            return None;
        }
    }
    Some(crate::session::shared_logs_dir().join("a2a-tasks.jsonl"))
}

pub fn append_a2a_task_log_to(path: &Path, entry: &A2aTaskLogEntry) -> Result<(), String> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create_dir_all failed: {e}"))?;
    }
    let line = serde_json::to_string(entry).map_err(|e| format!("serialize error: {e}"))?;
    rotate_a2a_log_if_large(path, A2A_LOG_MAX_BYTES);
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("open a2a log failed: {e}"))?;
    writeln!(f, "{line}").map_err(|e| format!("write a2a log failed: {e}"))
}

/// 로그가 `max_bytes` 를 넘었으면 `<이름>.jsonl.1` 로 옮긴다(이전 `.1` 은 대체). 실패해도 기록은 계속한다.
fn rotate_a2a_log_if_large(path: &Path, max_bytes: u64) {
    let too_big = std::fs::metadata(path).map(|m| m.len() > max_bytes).unwrap_or(false);
    if !too_big {
        return;
    }
    let mut rotated = path.as_os_str().to_owned();
    rotated.push(".1");
    let rotated = PathBuf::from(rotated);
    let _ = std::fs::remove_file(&rotated);
    if let Err(e) = std::fs::rename(path, &rotated) {
        eprintln!("[a2a] could not rotate the task log {}: {e}", path.display());
    }
}

/// 파일 끝에서 `want` 줄을 파싱할 만큼만 읽는다 — 로그가 커도 읽는 양은 일정하다. 모자라면 전체를 읽는다.
fn read_log_tail(path: &Path, want: usize) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let window = (want as u64).saturating_mul(A2A_LOG_BYTES_PER_ENTRY);
    if len <= window {
        let mut raw = String::new();
        f.read_to_string(&mut raw).ok()?;
        return Some(raw);
    }
    f.seek(SeekFrom::Start(len - window)).ok()?;
    let mut bytes = Vec::with_capacity(window as usize);
    f.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    // 첫 줄은 중간에서 잘렸을 수 있다.
    Some(match text.find('\n') {
        Some(i) => text[i + 1..].to_string(),
        None => String::new(),
    })
}

pub fn append_a2a_task_log(entry: &A2aTaskLogEntry) {
    if let Some(path) = default_a2a_log_path() {
        let _ = append_a2a_task_log_to(&path, entry);
    }
}

pub fn read_recent_a2a_tasks_from(path: &Path, limit: usize) -> Vec<A2aTaskLogEntry> {
    let cap = if limit == 0 {
        DEFAULT_LOG_READ_LIMIT
    } else {
        limit.min(200)
    };
    let parse = |raw: &str| -> Vec<A2aTaskLogEntry> {
        raw.lines()
            .rev()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str::<A2aTaskLogEntry>(l).ok())
            .take(cap)
            .collect()
    };
    let Some(tail) = read_log_tail(path, cap) else {
        return Vec::new();
    };
    let mut items = parse(&tail);
    if items.len() < cap {
        // 꼬리만으로 모자라면(긴 항목이 많을 때) 전체를 읽는다 — 결과는 예전과 같다.
        if let Ok(raw) = std::fs::read_to_string(path) {
            items = parse(&raw);
        }
    }
    // Return newest-first.
    if items.is_empty() {
        items.clear();
    }
    items
}

pub fn read_recent_a2a_tasks(limit: usize) -> Vec<A2aTaskLogEntry> {
    match default_a2a_log_path() {
        Some(path) => read_recent_a2a_tasks_from(&path, limit),
        None => Vec::new(),
    }
}

// ================================================================ Async A2A Client

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2aDiscoveryResult {
    pub ok: bool,
    pub card_url: String,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<AgentCard>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2aVerifyResult {
    pub ok: bool,
    pub agent_id: String,
    pub protocol: String,
    pub protocol_binding: String,
    pub latency_ms: u64,
    pub skills_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<AgentCard>,
    pub message: String,
}

pub struct A2aClient;

/// plan/06 §3.4(2026-12-05): 연결 단계 제한 시간 — 전체 `timeout_sec`와 별개로 항상 1~5초로 강제한다.
/// 전엔 `connect_timeout` 이 없어, 응답 없는 블랙홀 호스트를 상대로 `agents test`(Agent Card 조회)가
/// 전체 제한(최대 120초, 메시지 전송은 600초)까지 TCP 연결만 기다리며 멈춰 있었다.
pub(crate) fn a2a_connect_timeout(timeout_sec: u64) -> Duration {
    Duration::from_secs(timeout_sec.min(5).max(1))
}

/// 모든 `A2aClient` HTTP 호출이 쓰는 공용 풀 클라이언트 — 연결 제한은
/// [`a2a_connect_timeout`] 풀(1~5초)에서 재사용하고, 전체 요청 제한은 각 호출의
/// `RequestBuilder::timeout` 으로 건다 (plan/05 §3.2 + plan/06 §3.4).
pub(crate) fn a2a_http_client(timeout_sec: u64, _lo: u64, _hi: u64) -> Result<reqwest::Client, String> {
    let connect_secs = a2a_connect_timeout(timeout_sec).as_secs();
    Ok(crate::http_pool::shared_async_client_connect_secs(connect_secs).clone())
}

impl A2aClient {
    pub fn resolve_card_url(endpoint_or_card_url: &str, card_url_override: &str) -> String {
        let ov = card_url_override.trim();
        if !ov.is_empty() {
            return ov.to_string();
        }
        let base = endpoint_or_card_url.trim().trim_end_matches('/');
        if base.starts_with("a2a-stub://") || base.ends_with(".json") {
            return base.to_string();
        }
        format!("{base}{WELL_KNOWN_AGENT_CARD_PATH}")
    }

    pub async fn discover_agent_card(
        endpoint_or_card_url: &str,
        auth_bearer: Option<&str>,
        timeout_sec: u64,
    ) -> A2aDiscoveryResult {
        let started = Instant::now();
        let trimmed = endpoint_or_card_url.trim();
        if trimmed.is_empty() {
            return A2aDiscoveryResult {
                ok: false,
                card_url: String::new(),
                latency_ms: 0,
                card: None,
                message: crate::i18n::tr(
                    "A2A 엔드포인트 URL이 비어 있습니다.",
                    "A2A endpoint URL is empty.",
                ),
            };
        }

        if let Some(stub_name) = trimmed.strip_prefix("a2a-stub://") {
            if stub_name.starts_with("fail") {
                return A2aDiscoveryResult {
                    ok: false,
                    card_url: trimmed.to_string(),
                    latency_ms: started.elapsed().as_millis() as u64,
                    card: None,
                    message: format!("a2a-stub simulated discovery failure ({stub_name})"),
                };
            }
            let card = AgentCard {
                name: format!("Stub A2A Agent ({stub_name})"),
                description: "Deterministic offline A2A test agent".to_string(),
                supported_interfaces: vec![AgentInterface {
                    url: trimmed.to_string(),
                    protocol_binding: "JSONRPC".to_string(),
                    tenant: None,
                    protocol_version: A2A_PROTOCOL_VERSION.to_string(),
                }],
                version: "1.0.0".to_string(),
                capabilities: AgentCapabilities {
                    streaming: Some(false),
                    push_notifications: Some(false),
                    extended_agent_card: Some(false),
                },
                default_input_modes: vec!["text/plain".to_string()],
                default_output_modes: vec!["text/plain".to_string()],
                skills: vec![AgentSkill {
                    id: format!("stub_{stub_name}"),
                    name: format!("Stub Skill ({stub_name})"),
                    description: "Echoes & summarizes incoming A2A messages".to_string(),
                    tags: vec!["a2a".to_string(), "stub".to_string()],
                    ..Default::default()
                }],
                ..Default::default()
            };
            return A2aDiscoveryResult {
                ok: true,
                card_url: trimmed.to_string(),
                latency_ms: started.elapsed().as_millis() as u64,
                card: Some(card),
                message: crate::i18n::tr("A2A 스텁 Agent Card 확인", "A2A stub Agent Card verified"),
            };
        }

        let card_url = Self::resolve_card_url(trimmed, "");
        let client = match a2a_http_client(timeout_sec, 3, 120) {
            Ok(c) => c,
            Err(e) => {
                return A2aDiscoveryResult {
                    ok: false,
                    card_url,
                    latency_ms: started.elapsed().as_millis() as u64,
                    card: None,
                    message: e,
                };
            }
        };

        let req_timeout = Duration::from_secs(timeout_sec.clamp(3, 120));
        let mut req = client
            .get(&card_url)
            .timeout(req_timeout)
            .header("Accept", "application/json");
        if let Some(tok) = auth_bearer.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }

        match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                let latency_ms = started.elapsed().as_millis() as u64;
                if !status.is_success() {
                    let body = resp.text().await.unwrap_or_default();
                    return A2aDiscoveryResult {
                        ok: false,
                        card_url,
                        latency_ms,
                        card: None,
                        message: format!(
                            "HTTP {}: {}",
                            status.as_u16(),
                            truncate_str_utf8(body.trim(), 200)
                        ),
                    };
                }
                match resp.json::<Value>().await {
                    Ok(raw) => match parse_agent_card_flexible(&raw, trimmed) {
                        Ok(card) => {
                            let skills_n = card.skills.len();
                            let name = card.name.clone();
                            A2aDiscoveryResult {
                                ok: true,
                                card_url,
                                latency_ms,
                                card: Some(card),
                                message: crate::i18n::tr(
                                    &format!("Agent Card 탐색 성공: {name} ({latency_ms}ms · 스킬 {skills_n}개)"),
                                    &format!("Agent Card discovered: {name} ({latency_ms}ms · {skills_n} skill(s))"),
                                ),
                            }
                        }
                        Err(e) => A2aDiscoveryResult {
                            ok: false,
                            card_url,
                            latency_ms,
                            card: None,
                            message: format!("Invalid Agent Card JSON: {e}"),
                        },
                    },
                    Err(e) => A2aDiscoveryResult {
                        ok: false,
                        card_url,
                        latency_ms,
                        card: None,
                        message: format!("Failed to parse JSON: {e}"),
                    },
                }
            }
            Err(e) => A2aDiscoveryResult {
                ok: false,
                card_url,
                latency_ms: started.elapsed().as_millis() as u64,
                card: None,
                message: crate::i18n::tr(
                    &format!("Agent Card 조회 실패: {e}"),
                    &format!("Failed to fetch Agent Card: {e}"),
                ),
            },
        }
    }

    pub async fn send_message(
        endpoint_url: &str,
        protocol_binding: &str,
        auth_bearer: Option<&str>,
        req: &SendMessageRequest,
        timeout_sec: u64,
    ) -> Result<SendMessageResponse, String> {
        let base = endpoint_url.trim().trim_end_matches('/');
        if base.is_empty() {
            return Err("A2A endpoint_url is empty".to_string());
        }

        if let Some(stub_name) = base.strip_prefix("a2a-stub://") {
            if stub_name.starts_with("fail") {
                return Err(format!("a2a-stub simulated error ({stub_name})"));
            }
            let txt = req.message.extract_text();
            let tid = uuid::Uuid::new_v4().to_string();
            let cid = req
                .message
                .context_id
                .clone()
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let reply = format!(
                "[a2a-stub:{stub_name}] completed: {}",
                txt.lines().take(3).collect::<Vec<_>>().join(" ")
            );
            let task = Task {
                id: tid.clone(),
                context_id: cid.clone(),
                status: TaskStatus {
                    state: TaskState::Completed,
                    message: Some(Message::agent_text(&reply, Some(tid), Some(cid))),
                    timestamp: now_rfc3339(),
                },
                artifacts: vec![Artifact::text("result", &reply)],
                history: vec![req.message.clone()],
                metadata: Some(json!({ "stub": stub_name, "protocol": "A2A/1.0" })),
            };
            return Ok(SendMessageResponse::from_task(task));
        }

        let client = a2a_http_client(timeout_sec, 5, 600)?;

        let req_timeout = Duration::from_secs(timeout_sec.clamp(5, 600));
        let binding = protocol_binding.trim().to_ascii_uppercase();
        if binding == "HTTP+JSON" || binding == "HTTP_JSON" || binding == "REST" {
            let url = format!("{base}/message:send");
            let mut http_req = client.post(&url).timeout(req_timeout).json(req);
            if let Some(tok) = auth_bearer.map(str::trim).filter(|s| !s.is_empty()) {
                http_req = http_req.header("Authorization", format!("Bearer {tok}"));
            }
            let resp = http_req
                .send()
                .await
                .map_err(|e| format!("A2A HTTP+JSON send failed: {e}"))?;
            let status = resp.status();
            let raw_body = crate::http_pool::read_bounded_text(resp, 8 * 1024 * 1024)
                .await
                .map_err(|e| format!("A2A response read error: {e}"))?;
            if !status.is_success() {
                return Err(format!(
                    "HTTP {}: {}",
                    status.as_u16(),
                    truncate_str_utf8(raw_body.trim(), 300)
                ));
            }
            let val: Value = serde_json::from_str(&raw_body)
                .map_err(|e| format!("A2A response parse error: {e}"))?;
            return parse_send_message_response(&val);
        }

        // Default: JSON-RPC 2.0 (`method: "message/send"`)
        let rpc_req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: json!(uuid::Uuid::new_v4().to_string()),
            method: "message/send".to_string(),
            params: serde_json::to_value(req).unwrap_or_else(|_| json!({})),
        };
        let mut http_req = client.post(base).timeout(req_timeout).json(&rpc_req);
        if let Some(tok) = auth_bearer.map(str::trim).filter(|s| !s.is_empty()) {
            http_req = http_req.header("Authorization", format!("Bearer {tok}"));
        }
        let resp = http_req
            .send()
            .await
            .map_err(|e| format!("A2A JSON-RPC send failed: {e}"))?;
        let status = resp.status();
        let raw_body = crate::http_pool::read_bounded_text(resp, 8 * 1024 * 1024)
            .await
            .map_err(|e| format!("A2A JSON-RPC read error: {e}"))?;
        if !status.is_success() {
            return Err(format!(
                "HTTP {}: {}",
                status.as_u16(),
                truncate_str_utf8(raw_body.trim(), 300)
            ));
        }
        let rpc_resp: Value = serde_json::from_str(&raw_body)
            .map_err(|e| format!("A2A JSON-RPC parse error: {e}"))?;
        if let Some(err) = rpc_resp.get("error").filter(|e| !e.is_null()) {
            let msg = err
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("JSON-RPC error");
            return Err(format!("A2A JSON-RPC error: {msg}"));
        }
        let result_val = rpc_resp.get("result").unwrap_or(&rpc_resp);
        parse_send_message_response(result_val)
    }

    pub async fn get_task(
        endpoint_url: &str,
        protocol_binding: &str,
        auth_bearer: Option<&str>,
        task_id: &str,
        timeout_sec: u64,
    ) -> Result<Task, String> {
        let client = a2a_http_client(timeout_sec, 5, 120)?;
        let req_timeout = Duration::from_secs(timeout_sec.clamp(5, 120));
        Self::get_task_with_client(&client, endpoint_url, protocol_binding, auth_bearer, task_id, req_timeout).await
    }

    /// plan/06 §3.4(2026-12-05): `get_task` 와 같되 호출부가 만든 클라이언트를 재사용한다 — 원격
    /// A2A 작업을 500ms마다 폴링하는 루프(`agent_manager.rs`)가 틱마다 `reqwest::Client`(커넥션 풀·
    /// TLS 설정 포함)를 새로 만들던 낭비를 없앤다.
    pub async fn get_task_with_client(
        client: &reqwest::Client,
        endpoint_url: &str,
        protocol_binding: &str,
        auth_bearer: Option<&str>,
        task_id: &str,
        req_timeout: Duration,
    ) -> Result<Task, String> {
        let base = endpoint_url.trim().trim_end_matches('/');
        let binding = protocol_binding.trim().to_ascii_uppercase();
        if binding == "HTTP+JSON" || binding == "HTTP_JSON" || binding == "REST" {
            let url = format!("{base}/tasks/{task_id}");
            let mut req = client.get(&url).timeout(req_timeout);
            if let Some(tok) = auth_bearer.map(str::trim).filter(|s| !s.is_empty()) {
                req = req.header("Authorization", format!("Bearer {tok}"));
            }
            let resp = req.send().await.map_err(|e| format!("HTTP error: {e}"))?;
            let status = resp.status();
            let raw_body = crate::http_pool::read_bounded_text(resp, 8 * 1024 * 1024)
                .await
                .map_err(|e| format!("HTTP read error: {e}"))?;
            if !status.is_success() {
                return Err(format!("HTTP {}: {}", status.as_u16(), truncate_str_utf8(raw_body.trim(), 240)));
            }
            return serde_json::from_str::<Task>(&raw_body)
                .map_err(|e| format!("Task parse error: {e}"));
        }

        let rpc_req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: json!(uuid::Uuid::new_v4().to_string()),
            method: "tasks/get".to_string(),
            params: json!({ "id": task_id }),
        };
        let mut req = client.post(base).timeout(req_timeout).json(&rpc_req);
        if let Some(tok) = auth_bearer.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }
        let resp = req.send().await.map_err(|e| format!("HTTP error: {e}"))?;
        let status = resp.status();
        let raw_body = crate::http_pool::read_bounded_text(resp, 8 * 1024 * 1024)
            .await
            .map_err(|e| format!("HTTP read error: {e}"))?;
        if !status.is_success() {
            return Err(format!("HTTP {}: {}", status.as_u16(), truncate_str_utf8(raw_body.trim(), 240)));
        }
        let val: Value = serde_json::from_str(&raw_body)
            .map_err(|e| format!("JSON-RPC parse error: {e}"))?;
        if let Some(err) = val.get("error").filter(|e| !e.is_null()) {
            return Err(err["message"]
                .as_str()
                .unwrap_or("tasks/get error")
                .to_string());
        }
        serde_json::from_value::<Task>(val["result"].clone())
            .map_err(|e| format!("Task deserialize error: {e}"))
    }

    pub async fn cancel_task(
        endpoint_url: &str,
        protocol_binding: &str,
        auth_bearer: Option<&str>,
        task_id: &str,
        timeout_sec: u64,
    ) -> Result<Task, String> {
        let base = endpoint_url.trim().trim_end_matches('/');
        let client = a2a_http_client(timeout_sec, 5, 120)?;
        let req_timeout = Duration::from_secs(timeout_sec.clamp(5, 120));
        let binding = protocol_binding.trim().to_ascii_uppercase();
        if binding == "HTTP+JSON" || binding == "HTTP_JSON" || binding == "REST" {
            let url = format!("{base}/tasks/{task_id}:cancel");
            let mut req = client.post(&url).timeout(req_timeout).json(&json!({ "id": task_id }));
            if let Some(tok) = auth_bearer.map(str::trim).filter(|s| !s.is_empty()) {
                req = req.header("Authorization", format!("Bearer {tok}"));
            }
            let resp = req.send().await.map_err(|e| format!("HTTP error: {e}"))?;
            let status = resp.status();
            let raw_body = crate::http_pool::read_bounded_text(resp, 8 * 1024 * 1024)
                .await
                .map_err(|e| format!("HTTP read error: {e}"))?;
            if !status.is_success() {
                return Err(format!("HTTP {}: {}", status.as_u16(), truncate_str_utf8(raw_body.trim(), 240)));
            }
            return serde_json::from_str::<Task>(&raw_body)
                .map_err(|e| format!("Task parse error: {e}"));
        }

        let rpc_req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: json!(uuid::Uuid::new_v4().to_string()),
            method: "tasks/cancel".to_string(),
            params: json!({ "id": task_id }),
        };
        let mut req = client.post(base).timeout(req_timeout).json(&rpc_req);
        if let Some(tok) = auth_bearer.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }
        let resp = req.send().await.map_err(|e| format!("HTTP error: {e}"))?;
        let status = resp.status();
        let raw_body = crate::http_pool::read_bounded_text(resp, 8 * 1024 * 1024)
            .await
            .map_err(|e| format!("HTTP read error: {e}"))?;
        if !status.is_success() {
            return Err(format!("HTTP {}: {}", status.as_u16(), truncate_str_utf8(raw_body.trim(), 240)));
        }
        let val: Value = serde_json::from_str(&raw_body)
            .map_err(|e| format!("JSON-RPC parse error: {e}"))?;
        if let Some(err) = val.get("error").filter(|e| !e.is_null()) {
            return Err(err["message"]
                .as_str()
                .unwrap_or("tasks/cancel error")
                .to_string());
        }
        serde_json::from_value::<Task>(val["result"].clone())
            .map_err(|e| format!("Task deserialize error: {e}"))
    }

    pub async fn verify_endpoint(
        agent_id: &str,
        endpoint_url: &str,
        card_url_override: &str,
        protocol_binding: &str,
        auth_bearer: Option<&str>,
        timeout_sec: u64,
    ) -> A2aVerifyResult {
        let target = if !card_url_override.trim().is_empty() {
            card_url_override.trim()
        } else {
            endpoint_url.trim()
        };
        let disc = Self::discover_agent_card(target, auth_bearer, timeout_sec).await;
        let requested_binding = if protocol_binding.trim().is_empty() {
            "JSONRPC".to_string()
        } else {
            protocol_binding.trim().to_ascii_uppercase()
        };
        if !disc.ok {
            return A2aVerifyResult {
                ok: false,
                agent_id: agent_id.to_string(),
                protocol: format!("A2A/{A2A_PROTOCOL_VERSION}"),
                protocol_binding: requested_binding,
                latency_ms: disc.latency_ms,
                skills_count: 0,
                card: None,
                message: disc.message,
            };
        }
        let card = disc.card.unwrap();
        let skills_count = card.skills.len();
        let binding_supported = card.supported_interfaces.is_empty()
            || card
                .supported_interfaces
                .iter()
                .any(|iface| iface.protocol_binding.eq_ignore_ascii_case(&requested_binding));
        if !binding_supported {
            return A2aVerifyResult {
                ok: false,
                agent_id: agent_id.to_string(),
                protocol: format!("A2A/{A2A_PROTOCOL_VERSION}"),
                protocol_binding: requested_binding.clone(),
                latency_ms: disc.latency_ms,
                skills_count,
                card: Some(card),
                message: crate::i18n::tr(
                    &format!("Agent Card는 응답했으나 요청한 바인딩({requested_binding})이 supportedInterfaces에 없습니다."),
                    &format!("Agent Card fetched, but requested binding ({requested_binding}) is not in supportedInterfaces."),
                ),
            };
        }
        A2aVerifyResult {
            ok: true,
            agent_id: agent_id.to_string(),
            protocol: format!("A2A/{A2A_PROTOCOL_VERSION}"),
            protocol_binding: requested_binding,
            latency_ms: disc.latency_ms,
            skills_count,
            card: Some(card),
            message: disc.message,
        }
    }
}

fn parse_agent_card_flexible(raw: &Value, fallback_url: &str) -> Result<AgentCard, String> {
    let mut card: AgentCard =
        serde_json::from_value(raw.clone()).map_err(|e| format!("{e}"))?;
    // Compat with A2A pre-1.0 AgentCard (`url` at top level instead of `supportedInterfaces`).
    if card.supported_interfaces.is_empty() {
        let legacy_url = raw
            .get("url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback_url);
        if !legacy_url.is_empty() {
            let preferred = raw
                .get("preferredTransport")
                .and_then(|v| v.as_str())
                .unwrap_or("JSONRPC");
            card.supported_interfaces.push(AgentInterface {
                url: legacy_url.to_string(),
                protocol_binding: preferred.to_string(),
                tenant: None,
                protocol_version: card
                    .version
                    .clone()
                    .if_empty_then(A2A_PROTOCOL_VERSION.to_string()),
            });
        }
    }
    if card.name.trim().is_empty() {
        return Err("missing required field 'name'".to_string());
    }
    Ok(card)
}

trait StringExt {
    fn if_empty_then(self, fallback: String) -> String;
}
impl StringExt for String {
    fn if_empty_then(self, fallback: String) -> String {
        if self.trim().is_empty() {
            fallback
        } else {
            self
        }
    }
}

fn parse_send_message_response(val: &Value) -> Result<SendMessageResponse, String> {
    if val.get("task").is_some() || val.get("message").is_some() {
        return serde_json::from_value::<SendMessageResponse>(val.clone())
            .map_err(|e| format!("SendMessageResponse decode failed: {e}"));
    }
    if val.get("status").is_some() && val.get("id").is_some() {
        let task: Task = serde_json::from_value(val.clone())
            .map_err(|e| format!("Task decode failed: {e}"))?;
        return Ok(SendMessageResponse::from_task(task));
    }
    if val.get("parts").is_some() && val.get("messageId").is_some() {
        let msg: Message = serde_json::from_value(val.clone())
            .map_err(|e| format!("Message decode failed: {e}"))?;
        return Ok(SendMessageResponse::from_message(msg));
    }
    Err(format!(
        "Unrecognized A2A SendMessage response payload: {}",
        truncate_str_utf8(&val.to_string(), 240)
    ))
}

// ================================================================ Loopback A2A HTTP Server

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;
pub type A2aMessageHandler = Arc<
    dyn Fn(Option<String>, SendMessageRequest) -> BoxFuture<Result<SendMessageResponse, String>>
        + Send
        + Sync,
>;

pub struct A2aHttpServer;

impl A2aHttpServer {
    /// Starts a pure Tokio loopback HTTP/1.1 A2A server serving AgentCards, JSON-RPC 2.0, and HTTP+JSON.
    pub async fn bind(
        bind_addr: &str,
        cards: Arc<Mutex<HashMap<String, AgentCard>>>,
        default_card: Arc<Mutex<AgentCard>>,
        store: A2aTaskStore,
        handler: A2aMessageHandler,
        required_token: Arc<Mutex<Option<String>>>,
    ) -> anyhow::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
        let listener = TcpListener::bind(bind_addr).await?;
        let addr = listener.local_addr()?;
        let bound_port = addr.port();
        // REL-M03: 동시 연결 수 상한으로 리소스 고갈(connection flood)을 막는다.
        let conn_sem = Arc::new(tokio::sync::Semaphore::new(64));
        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let Ok(permit) = conn_sem.clone().acquire_owned().await else {
                    break;
                };
                let cards_c = cards.clone();
                let def_c = default_card.clone();
                let store_c = store.clone();
                let handler_c = handler.clone();
                let token_c = required_token.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let _ = handle_http_conn(stream, bound_port, cards_c, def_c, store_c, handler_c, token_c).await;
                });
            }
        });
        Ok((addr, handle))
    }
}

/// HTTP `Transfer-Encoding: chunked` 본문을 디코딩한다.
/// - `Ok(Some(bytes))`: 종료 청크(`0\r\n\r\n`)까지 완결
/// - `Ok(None)`: 아직 더 읽어야 함
/// - `Err(())`: 형식 오류
fn decode_chunked_body(raw: &[u8]) -> Result<Option<Vec<u8>>, ()> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        let Some(rel_end) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            return Ok(None);
        };
        let size_line = std::str::from_utf8(&raw[pos..pos + rel_end]).map_err(|_| ())?;
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex_part, 16).map_err(|_| ())?;
        pos += rel_end + 2;
        if chunk_len == 0 {
            // Optional trailers terminated by \r\n (or empty \r\n right after 0\r\n).
            if raw[pos..].starts_with(b"\r\n") {
                return Ok(Some(out));
            }
            if let Some(tr_end) = raw[pos..].windows(4).position(|w| w == b"\r\n\r\n") {
                let _ = tr_end;
                return Ok(Some(out));
            }
            return Ok(None);
        }
        if out.len().saturating_add(chunk_len) > MAX_HTTP_BODY_BYTES {
            return Err(());
        }
        if raw.len() < pos + chunk_len + 2 {
            return Ok(None);
        }
        out.extend_from_slice(&raw[pos..pos + chunk_len]);
        if &raw[pos + chunk_len..pos + chunk_len + 2] != b"\r\n" {
            return Err(());
        }
        pos += chunk_len + 2;
    }
}

async fn handle_http_conn(
    mut stream: TcpStream,
    bound_port: u16,
    cards: Arc<Mutex<HashMap<String, AgentCard>>>,
    default_card: Arc<Mutex<AgentCard>>,
    store: A2aTaskStore,
    handler: A2aMessageHandler,
    required_token: Arc<Mutex<Option<String>>>,
) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_length: usize = 0;
    let mut is_chunked = false;
    let mut decoded_chunked: Option<Vec<u8>> = None;

    let read_res = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if header_end.is_none() {
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    let head_str = String::from_utf8_lossy(&buf[..pos]);
                    let raw_content_length = head_str
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                v.trim().parse::<usize>().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    // REL-M03: Content-Length 가 상한을 넘으면 자르지 말고 즉시 413 으로 거절한다.
                    if raw_content_length > MAX_HTTP_BODY_BYTES {
                        return write_json_response(
                            &mut stream,
                            413,
                            "Payload Too Large",
                            &json!({ "error": "payload too large" }),
                        )
                        .await
                        .map(|()| false);
                    }
                    content_length = raw_content_length;
                    is_chunked = head_str.lines().any(|line| {
                        let Some((k, v)) = line.split_once(':') else {
                            return false;
                        };
                        k.trim().eq_ignore_ascii_case("transfer-encoding")
                            && v.to_ascii_lowercase().contains("chunked")
                    });
                }
            }
            if let Some(he) = header_end {
                if is_chunked {
                    match decode_chunked_body(&buf[he..]) {
                        Ok(Some(decoded)) => {
                            decoded_chunked = Some(decoded);
                            break;
                        }
                        Ok(None) => {}
                        Err(()) => {
                            return write_json_response(
                                &mut stream,
                                400,
                                "Bad Request",
                                &json!({ "error": "invalid chunked body" }),
                            )
                            .await
                            .map(|()| false);
                        }
                    }
                } else if buf.len() >= he + content_length {
                    break;
                }
            }
            if buf.len() > MAX_HTTP_BODY_BYTES + 16_384 {
                return write_json_response(
                    &mut stream,
                    413,
                    "Payload Too Large",
                    &json!({ "error": "payload too large" }),
                )
                .await
                .map(|()| false);
            }
        }
        Ok::<bool, std::io::Error>(true)
    })
    .await;

    match read_res {
        Ok(Ok(true)) => {}
        Ok(Ok(false)) => return Ok(()),
        Ok(Err(e)) => return Err(e),
        Err(_) => {
            let _ = write_json_response(
                &mut stream,
                408,
                "Request Timeout",
                &json!({ "error": "request read timed out" }),
            )
            .await;
            return Ok(());
        }
    }

    let Some(he) = header_end else {
        return Ok(());
    };
    let head_str = String::from_utf8_lossy(&buf[..he]);
    let request_line = head_str.lines().next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_ascii_uppercase();
    let raw_target = parts.next().unwrap_or("/");
    let path = raw_target.split('?').next().unwrap_or("/");
    let body_slice: &[u8] = match &decoded_chunked {
        Some(v) => v.as_slice(),
        None => &buf[he..buf.len().min(he + content_length)],
    };

    // SEC-M01: DNS 리바인딩 방어 — Host 헤더가 존재하면 루프백(127.0.0.1/localhost/[::1])이어야 한다.
    if !host_header_is_loopback_or_absent(&head_str) {
        return write_json_response(&mut stream, 403, "Forbidden", &json!({ "error": "invalid Host header" })).await;
    }

    // BUG-112 + SEC-M01: Origin 이 존재하면 이 루프백 서버 자신의 출처(호스트+포트)일 때만 허용한다.
    if !origin_is_same_loopback_server_or_absent_for_port(&head_str, Some(bound_port)) {
        return write_json_response(&mut stream, 403, "Forbidden", &json!({ "error": "cross-origin request blocked" })).await;
    }

    // BUG-112: Origin 검사는 브라우저발 요청만 막는다 — 같은 PC의 다른 "프로그램"(Origin 헤더를
    // 안 보냄)까지 막으려면 공유 비밀 토큰이 필요하다. 사용자가 설정에서 켰을 때만 요구하고,
    // discovery(`/.well-known/...`)는 A2A 스펙상 공개가 맞으므로 예외로 둔다.
    let is_discovery = method == "GET"
        && (path == WELL_KNOWN_AGENT_CARD_PATH
            || (path.starts_with("/agents/") && path.ends_with(WELL_KNOWN_AGENT_CARD_PATH)));
    if !is_discovery {
        let token_now = required_token.lock().ok().and_then(|g| g.clone());
        if let Some(token) = token_now {
            if !bearer_token_matches(&head_str, &token) {
                return write_json_response(&mut stream, 401, "Unauthorized", &json!({ "error": "missing or incorrect bearer token" })).await;
            }
        }
    }

    if method == "GET" && path == WELL_KNOWN_AGENT_CARD_PATH {
        let card = default_card.lock().map(|c| c.clone()).unwrap_or_default();
        return write_json_response(&mut stream, 200, "OK", &json!(card)).await;
    }

    if method == "GET" && path.starts_with("/agents/") && path.ends_with(WELL_KNOWN_AGENT_CARD_PATH) {
        let mid = path
            .trim_start_matches("/agents/")
            .trim_end_matches(WELL_KNOWN_AGENT_CARD_PATH);
        let found = cards
            .lock()
            .ok()
            .and_then(|map| map.get(mid).cloned());
        return match found {
            Some(card) => write_json_response(&mut stream, 200, "OK", &json!(card)).await,
            None => write_json_response(&mut stream, 404, "Not Found", &json!({ "error": "agent card not found" })).await,
        };
    }

    if method == "GET" && path == "/tasks" {
        let list = store.list_tasks(&ListTasksRequest::default());
        return write_json_response(&mut stream, 200, "OK", &json!(list)).await;
    }

    if method == "GET" && path.starts_with("/tasks/") {
        let tid = path.trim_start_matches("/tasks/");
        return match store.get_task(tid, None) {
            Some(t) => write_json_response(&mut stream, 200, "OK", &json!(t)).await,
            None => write_json_response(&mut stream, 404, "Not Found", &json!({ "error": "task not found" })).await,
        };
    }

    if method == "POST" && path.starts_with("/tasks/") && path.ends_with(":cancel") {
        let tid = path
            .trim_start_matches("/tasks/")
            .trim_end_matches(":cancel");
        return match store.cancel_task(tid) {
            Ok(t) => write_json_response(&mut stream, 200, "OK", &json!(t)).await,
            Err(e) => write_json_response(&mut stream, 409, "Conflict", &json!({ "error": e })).await,
        };
    }

    // REL-H07: 에이전트별 하위 경로(`/agents/{id}/tasks...`) HTTP+JSON(REST) 라우팅 지원.
    // 전엔 `/agents/{id}/tasks/{tid}` GET 은 404, `:cancel` POST 는 JSON-RPC 폴백으로 떨어져 파싱 에러가 났다.
    if let Some(rest) = path.strip_prefix("/agents/") {
        if let Some((_aid, tail)) = rest.split_once('/') {
            if method == "GET" && tail == "tasks" {
                let list = store.list_tasks(&ListTasksRequest::default());
                return write_json_response(&mut stream, 200, "OK", &json!(list)).await;
            }
            if method == "GET" && tail.starts_with("tasks/") {
                let tid = tail.trim_start_matches("tasks/");
                return match store.get_task(tid, None) {
                    Some(t) => write_json_response(&mut stream, 200, "OK", &json!(t)).await,
                    None => write_json_response(&mut stream, 404, "Not Found", &json!({ "error": "task not found" })).await,
                };
            }
            if method == "POST" && tail.starts_with("tasks/") && tail.ends_with(":cancel") {
                let tid = tail.trim_start_matches("tasks/").trim_end_matches(":cancel");
                return match store.cancel_task(tid) {
                    Ok(t) => write_json_response(&mut stream, 200, "OK", &json!(t)).await,
                    Err(e) => write_json_response(&mut stream, 409, "Conflict", &json!({ "error": e })).await,
                };
            }
        }
    }

    if method == "POST" && path == "/message:send" {
        let Ok(req) = serde_json::from_slice::<SendMessageRequest>(body_slice) else {
            return write_json_response(&mut stream, 400, "Bad Request", &json!({ "error": "invalid SendMessageRequest" })).await;
        };
        return match handler(None, req).await {
            Ok(resp) => write_json_response(&mut stream, 200, "OK", &json!(resp)).await,
            Err(e) => write_json_response(&mut stream, 500, "Internal Server Error", &json!({ "error": e })).await,
        };
    }

    if method == "POST" && path.starts_with("/agents/") && path.ends_with("/message:send") {
        let aid = path
            .trim_start_matches("/agents/")
            .trim_end_matches("/message:send")
            .to_string();
        let Ok(req) = serde_json::from_slice::<SendMessageRequest>(body_slice) else {
            return write_json_response(&mut stream, 400, "Bad Request", &json!({ "error": "invalid SendMessageRequest" })).await;
        };
        return match handler(Some(aid), req).await {
            Ok(resp) => write_json_response(&mut stream, 200, "OK", &json!(resp)).await,
            Err(e) => write_json_response(&mut stream, 500, "Internal Server Error", &json!({ "error": e })).await,
        };
    }

    if method == "POST" && (path == "/" || path.starts_with("/agents/")) {
        let agent_id = if path.starts_with("/agents/") {
            Some(path.trim_start_matches("/agents/").trim_end_matches('/').to_string())
        } else {
            None
        };
        let Ok(rpc) = serde_json::from_slice::<JsonRpcRequest>(body_slice) else {
            let err_resp = JsonRpcResponse {
                jsonrpc: "2.0".to_string(),
                id: Value::Null,
                result: None,
                error: Some(JsonRpcError {
                    code: -32700,
                    message: "Parse error".to_string(),
                    data: None,
                }),
            };
            return write_json_response(&mut stream, 400, "Bad Request", &json!(err_resp)).await;
        };

        let resp = match rpc.method.as_str() {
            "message/send" | "SendMessage" => {
                match serde_json::from_value::<SendMessageRequest>(rpc.params.clone()) {
                    Ok(req) => match handler(agent_id, req).await {
                        Ok(res) => JsonRpcResponse {
                            jsonrpc: "2.0".to_string(),
                            id: rpc.id,
                            result: Some(json!(res)),
                            error: None,
                        },
                        Err(e) => JsonRpcResponse {
                            jsonrpc: "2.0".to_string(),
                            id: rpc.id,
                            result: None,
                            error: Some(JsonRpcError {
                                code: -32000,
                                message: e,
                                data: None,
                            }),
                        },
                    },
                    Err(e) => JsonRpcResponse {
                        jsonrpc: "2.0".to_string(),
                        id: rpc.id,
                        result: None,
                        error: Some(JsonRpcError {
                            code: -32602,
                            message: format!("Invalid params: {e}"),
                            data: None,
                        }),
                    },
                }
            }
            "tasks/get" | "GetTask" => {
                match serde_json::from_value::<GetTaskRequest>(rpc.params.clone()) {
                    Ok(req) => match store.get_task(&req.id, req.history_length) {
                        Some(task) => JsonRpcResponse {
                            jsonrpc: "2.0".to_string(),
                            id: rpc.id,
                            result: Some(json!(task)),
                            error: None,
                        },
                        None => JsonRpcResponse {
                            jsonrpc: "2.0".to_string(),
                            id: rpc.id,
                            result: None,
                            error: Some(JsonRpcError {
                                code: -32001,
                                message: format!("Task '{}' not found", req.id),
                                data: None,
                            }),
                        },
                    },
                    Err(e) => JsonRpcResponse {
                        jsonrpc: "2.0".to_string(),
                        id: rpc.id,
                        result: None,
                        error: Some(JsonRpcError {
                            code: -32602,
                            message: format!("Invalid params: {e}"),
                            data: None,
                        }),
                    },
                }
            }
            "tasks/list" | "ListTasks" => {
                let req = serde_json::from_value::<ListTasksRequest>(rpc.params.clone())
                    .unwrap_or_default();
                JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: rpc.id,
                    result: Some(json!(store.list_tasks(&req))),
                    error: None,
                }
            }
            "tasks/cancel" | "CancelTask" => {
                match serde_json::from_value::<CancelTaskRequest>(rpc.params.clone()) {
                    Ok(req) => match store.cancel_task(&req.id) {
                        Ok(task) => JsonRpcResponse {
                            jsonrpc: "2.0".to_string(),
                            id: rpc.id,
                            result: Some(json!(task)),
                            error: None,
                        },
                        Err(e) => JsonRpcResponse {
                            jsonrpc: "2.0".to_string(),
                            id: rpc.id,
                            result: None,
                            error: Some(JsonRpcError {
                                code: -32002,
                                message: e,
                                data: None,
                            }),
                        },
                    },
                    Err(e) => JsonRpcResponse {
                        jsonrpc: "2.0".to_string(),
                        id: rpc.id,
                        result: None,
                        error: Some(JsonRpcError {
                            code: -32602,
                            message: format!("Invalid params: {e}"),
                            data: None,
                        }),
                    },
                }
            }
            "agent/getCard" | "GetExtendedAgentCard" => {
                let card = if let Some(aid) = agent_id.as_deref() {
                    cards.lock().ok().and_then(|m| m.get(aid).cloned())
                } else {
                    default_card.lock().ok().map(|c| c.clone())
                };
                match card {
                    Some(c) => JsonRpcResponse {
                        jsonrpc: "2.0".to_string(),
                        id: rpc.id,
                        result: Some(json!(c)),
                        error: None,
                    },
                    None => JsonRpcResponse {
                        jsonrpc: "2.0".to_string(),
                        id: rpc.id,
                        result: None,
                        error: Some(JsonRpcError {
                            code: -32001,
                            message: "Agent card not found".to_string(),
                            data: None,
                        }),
                    },
                }
            }
            other => JsonRpcResponse {
                jsonrpc: "2.0".to_string(),
                id: rpc.id,
                result: None,
                error: Some(JsonRpcError {
                    code: -32601,
                    message: format!("Method not found: {other}"),
                    data: None,
                }),
            },
        };
        return write_json_response(&mut stream, 200, "OK", &json!(resp)).await;
    }

    write_json_response(
        &mut stream,
        404,
        "Not Found",
        &json!({ "error": format!("No route for {method} {path}") }),
    )
    .await
}

/// SEC-M01: DNS 리바인딩 방어 — `Host` 헤더가 있으면 루프백 호스트만 허용한다.
fn host_header_is_loopback_or_absent(head_str: &str) -> bool {
    let Some(host_val) = head_str.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.trim().eq_ignore_ascii_case("host").then(|| v.trim().to_string())
    }) else {
        return true;
    };
    let candidate = format!("http://{host_val}");
    let Ok(parsed) = reqwest::Url::parse(&candidate) else {
        return false;
    };
    matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

/// 요청의 `Origin` 헤더가 없으면(브라우저가 아닌 보통의 A2A 클라이언트) 통과시키고, 있으면 그 출처의
/// 호스트가 루프백(`127.0.0.1` · `localhost` · `[::1]`)이고 포트도 일치할 때만 통과시킨다(BUG-112 + SEC-M01).
#[cfg(test)]
fn origin_is_same_loopback_server_or_absent(head_str: &str) -> bool {
    origin_is_same_loopback_server_or_absent_for_port(head_str, None)
}

fn origin_is_same_loopback_server_or_absent_for_port(head_str: &str, expected_port: Option<u16>) -> bool {
    let Some(origin) = head_str.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.trim().eq_ignore_ascii_case("origin").then(|| v.trim().to_string())
    }) else {
        return true;
    };
    let Ok(parsed) = reqwest::Url::parse(&origin) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    if !matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")) {
        return false;
    }
    if let Some(port) = expected_port {
        if parsed.port_or_known_default() != Some(port) {
            return false;
        }
    }
    true
}

/// 상수 시간 바이트 비교(타이밍 사이드채널 방지).
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let len_eq = a.len() == b.len();
    let max_len = a.len().max(b.len());
    let mut diff = 0u8;
    for i in 0..max_len {
        let ab = if i < a.len() { a[i] } else { 0 };
        let bb = if i < b.len() { b[i] } else { 0 };
        diff |= ab ^ bb;
    }
    len_eq && diff == 0
}

/// `Authorization: Bearer <token>` 헤더가 정확히 일치하는가(BUG-112 + SEC-M01).
fn bearer_token_matches(head_str: &str, token: &str) -> bool {
    head_str
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.trim().eq_ignore_ascii_case("authorization").then(|| v.trim().to_string())
        })
        .and_then(|v| v.strip_prefix("Bearer ").map(str::to_string))
        .is_some_and(|got| constant_time_eq(got.as_bytes(), token.as_bytes()))
}

async fn write_json_response(
    stream: &mut TcpStream,
    code: u16,
    reason: &str,
    payload: &Value,
) -> std::io::Result<()> {
    let body = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_string());
    let resp = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    // REL-M03: 느린 피어에 대한 응답 쓰기가 무기한 멈추지 않도록 10초 제한을 건다.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        stream.write_all(resp.as_bytes()).await?;
        stream.shutdown().await
    })
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "response write timed out"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_origin_browser_requests_are_blocked_but_originless_clients_pass() {
        // 비브라우저 A2A 클라이언트(Origin 헤더 없음) — 통과.
        assert!(origin_is_same_loopback_server_or_absent("POST /message:send HTTP/1.1\r\nHost: 127.0.0.1:18790\r\n"));
        // 이 루프백 서버 자신에서 보낸(같은 포트의 페이지 등) Origin — 통과.
        assert!(origin_is_same_loopback_server_or_absent("POST /message:send HTTP/1.1\r\nOrigin: http://127.0.0.1:18790\r\n"));
        assert!(origin_is_same_loopback_server_or_absent("POST /message:send HTTP/1.1\r\nOrigin: http://localhost:18790\r\n"));
        // BUG-112: 공격자 페이지(다른 Origin)에서 보낸 드라이브-바이 요청 — 막는다.
        assert!(!origin_is_same_loopback_server_or_absent("POST /message:send HTTP/1.1\r\nOrigin: http://attacker.example\r\n"));
        assert!(!origin_is_same_loopback_server_or_absent("POST /message:send HTTP/1.1\r\nOrigin: null\r\n"));
    }

    #[test]
    fn agent_card_json_roundtrip_and_v1_camel_case() {
        let card = AgentCard {
            name: "Security Reviewer".to_string(),
            description: "Audits diffs and checks OWASP issues".to_string(),
            supported_interfaces: vec![AgentInterface {
                url: "http://127.0.0.1:18790/agents/sec".to_string(),
                protocol_binding: "JSONRPC".to_string(),
                tenant: None,
                protocol_version: A2A_PROTOCOL_VERSION.to_string(),
            }],
            version: "1.0.8".to_string(),
            capabilities: AgentCapabilities {
                streaming: Some(false),
                push_notifications: Some(false),
                extended_agent_card: Some(true),
            },
            default_input_modes: vec!["text/plain".to_string()],
            default_output_modes: vec!["text/plain".to_string()],
            skills: vec![AgentSkill {
                id: "sec_audit".to_string(),
                name: "Security Audit".to_string(),
                description: "Static security check".to_string(),
                tags: vec!["security".to_string()],
                ..Default::default()
            }],
            metadata: Some(json!({ "role": "보안 점검" })),
            ..Default::default()
        };
        let raw = serde_json::to_value(&card).unwrap();
        assert!(raw.get("supportedInterfaces").is_some());
        assert!(raw.get("defaultInputModes").is_some());
        let decoded: AgentCard = serde_json::from_value(raw).unwrap();
        assert_eq!(decoded, card);
    }

    #[test]
    fn task_store_lifecycle_and_cancel() {
        let store = A2aTaskStore::new();
        let t0 = store.create_task(
            Some("task_1"),
            Some("ctx_1"),
            Message::user_text("audit src/lib.rs", Some("ctx_1".into())),
            None,
        );
        assert_eq!(t0.status.state, TaskState::Submitted);

        let t1 = store
            .update_status("task_1", TaskState::Working, Some("scanning"))
            .unwrap();
        assert_eq!(t1.status.state, TaskState::Working);

        let canceled = store.cancel_task("task_1").unwrap();
        assert_eq!(canceled.status.state, TaskState::Canceled);
        assert!(store.cancel_task("task_1").is_err(), "cannot cancel terminal task twice");

        let t2 = store.create_task(
            Some("task_2"),
            Some("ctx_1"),
            Message::user_text("summarize", Some("ctx_1".into())),
            None,
        );
        assert_eq!(t2.id, "task_2");
        store.add_artifact("task_2", Artifact::text("summary", "All good."));
        store.update_status("task_2", TaskState::Completed, Some("done"));
        let fetched = store.get_task("task_2", Some(5)).unwrap();
        assert_eq!(fetched.extract_output_text(), "All good.");

        let listed = store.list_tasks(&ListTasksRequest {
            context_id: Some("ctx_1".into()),
            include_artifacts: Some(true),
            ..Default::default()
        });
        assert_eq!(listed.total_size, 2);
    }

    /// D-10(plan/14): 큰 로그도 끝에서부터 필요한 만큼만 읽고, 결과는 전체를 읽던 때와 같다(최신순).
    #[test]
    fn d10_reading_recent_tasks_from_a_large_log_matches_a_full_read() {
        let dir = std::env::temp_dir().join(format!("connect-a2a-log-tail-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a2a-tasks.jsonl");
        for i in 1..=300 {
            append_a2a_task_log_to(
                &file,
                &A2aTaskLogEntry { task_id: format!("t-{i}"), summary: "x".repeat(200), ..Default::default() },
            )
            .unwrap();
        }
        assert!(std::fs::metadata(&file).unwrap().len() > 5 * A2A_LOG_BYTES_PER_ENTRY, "the log must be larger than the tail window");
        let recent = read_recent_a2a_tasks_from(&file, 5);
        let ids: Vec<&str> = recent.iter().map(|e| e.task_id.as_str()).collect();
        assert_eq!(ids, ["t-300", "t-299", "t-298", "t-297", "t-296"]);
        // 한도보다 항목이 적은 작은 로그도 그대로 읽힌다.
        let small = dir.join("small.jsonl");
        append_a2a_task_log_to(&small, &A2aTaskLogEntry { task_id: "only".into(), ..Default::default() }).unwrap();
        assert_eq!(read_recent_a2a_tasks_from(&small, 10).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-10: 임계를 넘으면 `.1` 로 한 번 돌리고 새 파일에서 이어 쓴다(이전 `.1` 은 대체).
    #[test]
    fn d10_a2a_log_rotates_once_it_passes_the_size_limit() {
        let dir = std::env::temp_dir().join(format!("connect-a2a-log-rot-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a2a-tasks.jsonl");
        std::fs::write(&file, "x".repeat(300)).unwrap();
        rotate_a2a_log_if_large(&file, 1000);
        assert!(file.is_file(), "below the limit nothing moves");
        rotate_a2a_log_if_large(&file, 100);
        assert!(!file.exists());
        let rotated = dir.join("a2a-tasks.jsonl.1");
        assert_eq!(std::fs::metadata(&rotated).unwrap().len(), 300);
        std::fs::write(&file, "y".repeat(400)).unwrap();
        rotate_a2a_log_if_large(&file, 100);
        assert_eq!(std::fs::metadata(&rotated).unwrap().len(), 400, "the previous .1 is replaced");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a2a_task_log_jsonl_roundtrip() {
        let dir = std::env::temp_dir().join(format!("connect-a2a-log-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a2a-tasks.jsonl");
        for i in 1..=3 {
            append_a2a_task_log_to(
                &file,
                &A2aTaskLogEntry {
                    task_id: format!("t-{i}"),
                    context_id: "ctx".into(),
                    from_agent: "main_orchestrator".into(),
                    to_agent: "sub_sec".into(),
                    to_name: "Security".into(),
                    stage: "AUTO".into(),
                    transport: "a2a_local".into(),
                    state: "TASK_STATE_COMPLETED".into(),
                    ok: true,
                    latency_ms: 42 + i as u64,
                    summary: format!("item {i}"),
                    error: None,
                    timestamp: now_rfc3339(),
                },
            )
            .unwrap();
        }
        let recent = read_recent_a2a_tasks_from(&file, 2);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].task_id, "t-3");
        assert_eq!(recent[1].task_id, "t-2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a2a_stub_discover_and_send() {
        let ok = A2aClient::discover_agent_card("a2a-stub://reviewer", None, 5).await;
        assert!(ok.ok);
        assert_eq!(ok.card.as_ref().unwrap().skills.len(), 1);

        let fail = A2aClient::discover_agent_card("a2a-stub://fail_down", None, 5).await;
        assert!(!fail.ok);

        let sent = A2aClient::send_message(
            "a2a-stub://reviewer",
            "JSONRPC",
            None,
            &SendMessageRequest {
                message: Message::user_text("review diff", None),
                ..Default::default()
            },
            5,
        )
        .await
        .unwrap();
        assert_eq!(sent.task_state(), TaskState::Completed);
        assert!(sent.extract_output_text().contains("[a2a-stub:reviewer]"));
    }

    #[tokio::test]
    async fn loopback_a2a_http_server_discover_and_jsonrpc_send_get_cancel() {
        let store = A2aTaskStore::new();
        let store_h = store.clone();
        let def_card = Arc::new(Mutex::new(AgentCard {
            name: "Local Peer Agent".to_string(),
            description: "Loopback A2A peer".to_string(),
            supported_interfaces: vec![
                AgentInterface {
                    url: "http://127.0.0.1".to_string(),
                    protocol_binding: "JSONRPC".to_string(),
                    tenant: None,
                    protocol_version: A2A_PROTOCOL_VERSION.to_string(),
                },
                AgentInterface {
                    url: "http://127.0.0.1".to_string(),
                    protocol_binding: "HTTP+JSON".to_string(),
                    tenant: None,
                    protocol_version: A2A_PROTOCOL_VERSION.to_string(),
                },
            ],
            version: "1.0.8".to_string(),
            skills: vec![AgentSkill {
                id: "echo_skill".to_string(),
                name: "Echo".to_string(),
                description: "Echoes prompt".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        let cards = Arc::new(Mutex::new(HashMap::new()));
        let handler: A2aMessageHandler = Arc::new(move |_aid, req| {
            let store_c = store_h.clone();
            Box::pin(async move {
                let txt = req.message.extract_text();
                let stay_working = txt.contains("KEEP_WORKING");
                let ctx_id = req.message.context_id.clone();
                let t = store_c.create_task(None, ctx_id.as_deref(), req.message, None);
                if stay_working {
                    let t2 = store_c.update_status(&t.id, TaskState::Working, Some("in progress")).unwrap();
                    Ok(SendMessageResponse::from_task(t2))
                } else {
                    store_c.add_artifact(&t.id, Artifact::text("out", format!("echo:{txt}")));
                    let t2 = store_c.update_status(&t.id, TaskState::Completed, Some("done")).unwrap();
                    Ok(SendMessageResponse::from_task(t2))
                }
            })
        });

        let (addr, server_handle) =
            A2aHttpServer::bind("127.0.0.1:0", cards, def_card, store.clone(), handler, Arc::new(Mutex::new(None)))
                .await
                .unwrap();
        let base = format!("http://{addr}");

        let ver = A2aClient::verify_endpoint("peer_1", &base, "", "JSONRPC", None, 5).await;
        assert!(ver.ok, "verify failed: {}", ver.message);
        assert_eq!(ver.skills_count, 1);

        let sent = A2aClient::send_message(
            &base,
            "JSONRPC",
            None,
            &SendMessageRequest {
                message: Message::user_text("hello a2a", None),
                ..Default::default()
            },
            5,
        )
        .await
        .unwrap();
        assert_eq!(sent.task_state(), TaskState::Completed);
        assert_eq!(sent.extract_output_text(), "echo:hello a2a");
        let tid = sent.task_id().unwrap().to_string();

        let fetched = A2aClient::get_task(&base, "JSONRPC", None, &tid, 5).await.unwrap();
        assert_eq!(fetched.id, tid);

        let working = A2aClient::send_message(
            &base,
            "JSONRPC",
            None,
            &SendMessageRequest {
                message: Message::user_text("KEEP_WORKING please", None),
                ..Default::default()
            },
            5,
        )
        .await
        .unwrap();
        let wid = working.task_id().unwrap().to_string();
        let canceled = A2aClient::cancel_task(&base, "JSONRPC", None, &wid, 5).await.unwrap();
        assert_eq!(canceled.status.state, TaskState::Canceled);

        server_handle.abort();
    }

    #[tokio::test]
    async fn loopback_a2a_http_server_http_json_binding() {
        let store = A2aTaskStore::new();
        let store_h = store.clone();
        let def_card = Arc::new(Mutex::new(AgentCard {
            name: "HTTP+JSON Peer".to_string(),
            description: "REST A2A peer".to_string(),
            supported_interfaces: vec![AgentInterface {
                url: "http://127.0.0.1".to_string(),
                protocol_binding: "HTTP+JSON".to_string(),
                tenant: None,
                protocol_version: A2A_PROTOCOL_VERSION.to_string(),
            }],
            version: "1.0.8".to_string(),
            ..Default::default()
        }));
        let cards = Arc::new(Mutex::new(HashMap::new()));
        let handler: A2aMessageHandler = Arc::new(move |_aid, req| {
            let store_c = store_h.clone();
            Box::pin(async move {
                let txt = req.message.extract_text();
                let t = store_c.create_task(None, None, req.message, None);
                store_c.add_artifact(&t.id, Artifact::text("rest", format!("rest:{txt}")));
                let t2 = store_c.update_status(&t.id, TaskState::Completed, None).unwrap();
                Ok(SendMessageResponse::from_task(t2))
            })
        });

        let (addr, server_handle) =
            A2aHttpServer::bind("127.0.0.1:0", cards, def_card, store, handler, Arc::new(Mutex::new(None)))
                .await
                .unwrap();
        let base = format!("http://{addr}");
        let sent = A2aClient::send_message(
            &base,
            "HTTP+JSON",
            None,
            &SendMessageRequest {
                message: Message::user_text("ping rest", None),
                ..Default::default()
            },
            5,
        )
        .await
        .unwrap();
        assert_eq!(sent.extract_output_text(), "rest:ping rest");
        let tid = sent.task_id().unwrap().to_string();
        let got = A2aClient::get_task(&base, "HTTP+JSON", None, &tid, 5).await.unwrap();
        assert_eq!(got.status.state, TaskState::Completed);
        // plan/06 §3.4: 폴링 루프가 쓰는 "클라이언트 하나를 여러 번 재사용" 경로도 같은 결과를 낸다.
        let shared = a2a_http_client(5, 5, 120).unwrap();
        for _ in 0..3 {
            let again = A2aClient::get_task_with_client(&shared, &base, "HTTP+JSON", None, &tid, Duration::from_secs(10)).await.unwrap();
            assert_eq!(again.status.state, TaskState::Completed);
        }

        server_handle.abort();
    }

    #[test]
    fn connect_timeout_is_always_clamped_between_one_and_five_seconds() {
        // plan/06 §3.4: 전체 제한이 몇 초든 연결 단계는 최대 5초, 최소 1초.
        assert_eq!(a2a_connect_timeout(0), Duration::from_secs(1));
        assert_eq!(a2a_connect_timeout(3), Duration::from_secs(3));
        assert_eq!(a2a_connect_timeout(60), Duration::from_secs(5));
        assert_eq!(a2a_connect_timeout(600), Duration::from_secs(5));
    }

    #[tokio::test]
    async fn discovering_a_blackhole_host_fails_within_the_connect_timeout_not_the_full_timeout() {
        // plan/06 §3.4/§4-2: 라우팅되지 않는 TEST-NET-1 주소(192.0.2.1). 전엔 `connect_timeout` 이
        // 없어 전체 제한(여기선 60초) 동안 연결만 기다렸다. 네트워크에 따라 즉시 "unreachable" 로
        // 끝날 수도 있다 — 어느 쪽이든 5초 연결 제한 + 여유 안에 실패로 돌아와야 한다.
        let started = Instant::now();
        let res = A2aClient::discover_agent_card("http://192.0.2.1:9", None, 60).await;
        assert!(!res.ok, "{}", res.message);
        assert!(started.elapsed() < Duration::from_secs(9), "took {:?}: {}", started.elapsed(), res.message);
    }

    #[tokio::test]
    async fn real_loopback_server_rejects_a_cross_origin_browser_request_but_still_serves_a_normal_client() {
        // BUG-112: 실제로 떠 있는 로컬 A2A 서버에 (1) 공격자 페이지가 보냈을 법한 요청(Origin: 다른 출처,
        // 인증 헤더 없음)을 보내면 403 으로 막히고, (2) Origin 헤더가 없는 보통의 A2A 클라이언트는 그대로
        // 처리된다는 것을 실제 TCP 연결로 확인한다(순수 함수 단위 시험이 아니라 서버 자체로).
        let store = A2aTaskStore::new();
        let def_card = Arc::new(Mutex::new(AgentCard::default()));
        let cards = Arc::new(Mutex::new(HashMap::new()));
        let handler: A2aMessageHandler = Arc::new(move |_aid, req| {
            Box::pin(async move { Ok(SendMessageResponse::from_task(A2aTaskStore::new().create_task(None, None, req.message, None))) })
        });
        let (addr, server_handle) = A2aHttpServer::bind("127.0.0.1:0", cards, def_card, store, handler, Arc::new(Mutex::new(None))).await.unwrap();

        let raw_request = |extra_headers: &str| {
            format!(
                "GET /.well-known/agent-card.json HTTP/1.1\r\nHost: {addr}\r\n{extra_headers}Connection: close\r\n\r\n"
            )
        };
        let send_and_read_status = |req: String| async move {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream.write_all(req.as_bytes()).await.unwrap();
            let mut buf = Vec::new();
            stream.read_to_end(&mut buf).await.unwrap();
            String::from_utf8_lossy(&buf).lines().next().unwrap_or("").to_string()
        };

        let blocked = send_and_read_status(raw_request("Origin: http://attacker.example\r\n")).await;
        assert!(blocked.contains("403"), "{blocked}");

        let allowed = send_and_read_status(raw_request("")).await;
        assert!(allowed.contains("200"), "{allowed}");

        server_handle.abort();
    }

    #[tokio::test]
    async fn real_loopback_server_with_a_required_token_blocks_non_browser_callers_without_it() {
        // BUG-112: Origin 검사는 브라우저만 막는다 — 같은 PC의 다른 "프로그램"(Origin 헤더 없음)은
        // 토큰을 요구해야 막힌다. discovery 는 토큰 없이도 통과해야 한다(A2A 스펙상 공개).
        let store = A2aTaskStore::new();
        let def_card = Arc::new(Mutex::new(AgentCard::default()));
        let cards = Arc::new(Mutex::new(HashMap::new()));
        let handler: A2aMessageHandler = Arc::new(move |_aid, req| {
            Box::pin(async move { Ok(SendMessageResponse::from_task(A2aTaskStore::new().create_task(None, None, req.message, None))) })
        });
        let token = Arc::new(Mutex::new(Some("s3cr3t".to_string())));
        let (addr, server_handle) = A2aHttpServer::bind("127.0.0.1:0", cards, def_card, store, handler, token.clone()).await.unwrap();

        let send = |req: String| async move {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream.write_all(req.as_bytes()).await.unwrap();
            let mut buf = Vec::new();
            stream.read_to_end(&mut buf).await.unwrap();
            String::from_utf8_lossy(&buf).lines().next().unwrap_or("").to_string()
        };

        let no_header = send(format!("GET /tasks HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")).await;
        assert!(no_header.contains("401"), "{no_header}");

        let wrong_token = send(format!("GET /tasks HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer nope\r\nConnection: close\r\n\r\n")).await;
        assert!(wrong_token.contains("401"), "{wrong_token}");

        let right_token = send(format!("GET /tasks HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer s3cr3t\r\nConnection: close\r\n\r\n")).await;
        assert!(right_token.contains("200"), "{right_token}");

        let discovery_without_token = send(format!("GET {WELL_KNOWN_AGENT_CARD_PATH} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")).await;
        assert!(discovery_without_token.contains("200"), "discovery must stay public: {discovery_without_token}");

        // 재시작 없이 꺼질 수 있어야 한다(데스크톱이 사용자가 체크박스를 끌 때 쓰는 경로).
        *token.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let now_allowed = send(format!("GET /tasks HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")).await;
        assert!(now_allowed.contains("200"), "{now_allowed}");

        server_handle.abort();
    }

    #[test]
    fn decode_chunked_body_decodes_chunks_and_rejects_malformed() {
        let raw = b"5\r\nhello\r\n1\r\n \r\n5\r\nworld\r\n0\r\n\r\n";
        assert_eq!(decode_chunked_body(raw).unwrap().unwrap(), b"hello world");
        assert!(decode_chunked_body(b"5\r\nhel").unwrap().is_none());
        assert!(decode_chunked_body(b"ZZZ\r\nbad\r\n0\r\n\r\n").is_err());
    }

    #[tokio::test]
    async fn sec_m01_and_rel_h07_host_rebinding_413_and_agent_scoped_rest_routes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        let store = A2aTaskStore::new();
        let created = store.create_task(Some("t-rest-1"), None, Message::user_text("hi", None), None);
        let def_card = Arc::new(Mutex::new(AgentCard::default()));
        let cards = Arc::new(Mutex::new(HashMap::new()));
        let handler: A2aMessageHandler = Arc::new(move |_aid, req| {
            Box::pin(async move { Ok(SendMessageResponse::from_task(A2aTaskStore::new().create_task(None, None, req.message, None))) })
        });
        let (addr, server_handle) = A2aHttpServer::bind(
            "127.0.0.1:0",
            cards,
            def_card,
            store.clone(),
            handler,
            Arc::new(Mutex::new(None)),
        )
        .await
        .unwrap();

        let send = |req: String| async move {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream.write_all(req.as_bytes()).await.unwrap();
            let mut buf = Vec::new();
            stream.read_to_end(&mut buf).await.unwrap();
            String::from_utf8_lossy(&buf).to_string()
        };

        // SEC-M01: DNS rebinding Host 차단 (403)
        let rebind = send("GET /tasks HTTP/1.1\r\nHost: evil.rebind.example:18790\r\nConnection: close\r\n\r\n".to_string()).await;
        assert!(rebind.starts_with("HTTP/1.1 403"), "DNS rebinding Host must be blocked: {rebind}");

        // REL-M03: 초과 Content-Length 즉시 413 거절
        let huge = send(format!("POST /message:send HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 99999999\r\nConnection: close\r\n\r\n")).await;
        assert!(huge.starts_with("HTTP/1.1 413"), "oversized Content-Length must return 413: {huge}");

        // REL-H07: /agents/{aid}/tasks/{tid} GET 및 :cancel POST 지원
        let got = send(format!("GET /agents/reviewer/tasks/{} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n", created.id)).await;
        assert!(got.starts_with("HTTP/1.1 200") && got.contains("t-rest-1"), "agent-scoped GET failed: {got}");
        let canceled = send(format!("POST /agents/reviewer/tasks/{}:cancel HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}", created.id)).await;
        assert!(canceled.starts_with("HTTP/1.1 200") && canceled.contains("TASK_STATE_CANCELED"), "agent-scoped cancel failed: {canceled}");

        // REL-M03: 이미 취소된 태스크는 update_status(Completed) 로 덮어쓰지 않는다.
        let after = store.update_status(&created.id, TaskState::Completed, Some("late")).unwrap();
        assert_eq!(after.status.state, TaskState::Canceled);

        server_handle.abort();
    }
}
