//! Connect Code Rust engine — 라이브러리.
//!
//! CLI(`main.rs`)와 데스크톱(`desktop`)이 공유하는 엔진 코어.
//! 프로바이더 · 도구 · 권한 · 세션 · 조종 파일 · 웹뷰 프로토콜.

pub mod a2a;
pub mod agent;
pub mod agent_manager;
pub mod skill_agents;
pub mod sub_agent_image;
pub mod sub_agent_tools;
pub mod agents;
pub mod args;
pub mod ast_grep;
pub mod background;
pub mod brain;
pub mod brain_vec;
pub mod cache_break;
pub mod bundled_skills;
pub mod claude_compat;
pub mod compact;
pub mod compact_quality;
pub mod config;
pub mod context_index;
pub mod context_store;
pub mod contract;
pub mod control;
pub mod cowork;
pub mod desktop;
pub mod image_sniff;
pub mod doctor;
pub mod exec_gate;
pub mod exec_log;
pub mod exec_trust;
pub mod file_ids;
pub mod file_read_cache;
pub mod gate;
pub mod goal;
pub mod heap_trim;
pub mod hooks;
pub mod http_pool;
pub mod i18n;
pub mod ledger;
pub mod lsp;
pub mod journal;
pub mod mcp;
pub mod mcp_host;
pub mod mcp_pool;
mod mcp_tool_cache;
pub mod memory;
pub mod memory_commands;
pub mod model;
pub mod model_server;
pub mod multiedit;
pub mod office;
pub mod ooxml_text;
mod ppt_layout;
pub mod omc;
pub mod p6_stores;
pub mod p8_context;
pub mod p10_tools;
pub mod p11_runtime;
pub mod p12_auth;
pub mod p13_merge;
pub mod p14_kb;
pub mod p15_mcp_skill;
pub mod grpc_server;
pub mod p16_admission;
pub mod p17_recovery;
pub mod p18_compact;
pub mod p19_undo;
pub mod integrations;
pub mod optional_feature_status;
pub mod p20_integrations;
pub mod pdf_font;
pub mod pdf_text;
pub mod p9_runtime;
pub mod schema;
pub mod tool_loop;
pub mod tool_name;
pub mod permissions;
mod shell_parse;
mod self_guard;
pub mod shell_text;
mod shell_timeouts;
pub mod plan;
pub mod plugin;
#[cfg(windows)]
pub mod process_tree;
pub mod provider;
pub mod recovery;
pub mod reasoning_echo;
pub mod run_history;
pub mod safe_git;
pub mod shell_readonly;
pub mod workspace_exec;
pub mod session;
pub mod skill;
pub mod smart_routing;
pub mod slash;
pub mod startup_prof;
pub mod stable;
pub mod storage;
pub mod text_tool_call;
pub mod tools;
pub mod trace;
pub mod trust;
pub mod tty;
pub mod tty_output;
pub mod undo;
pub mod user_changes;
pub mod verify;
pub mod web_search;
pub mod webview;
pub mod webview_protocol;
pub mod webview_state;
pub mod session_view;
pub mod vscode_secret_store;
pub mod workspace_guard;
pub mod env_vars;
pub mod xlsx;

// 계약 표 정본 — 엔진 public surface 에서 재export (세 호스트가 이 표를 기준으로 시험한다).
pub use contract::{
    CLI_FLAGS, ENV_VARS, HOST_TO_WEBVIEW, RUNTIME_EVENT_RENAMED, RUNTIME_EVENT_SILENT,
    RUNTIME_EVENTS, VS2022_HOST_ONLY, VS2022_LEGACY_SCREEN, WEBVIEW_TO_HOST,
};

// 공용 타입 파일 (06-계약표 §5 데이터 명세) — 세션 파일 형식 타입 + 나머지 엔티티 재수출.
pub use model::{SessionConversation, SessionEcho, SessionMessage, SessionStore};
