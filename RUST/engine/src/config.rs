//! 설정 — 원본 `src/config/schema.ts` 의 핵심 키만.
//!
//! 우선순위: **명시 플래그 > 설정 파일 > 환경변수 > 기본값**.
//! `connectCode.` 접두사가 있으면 벗긴다(원본과 같은 규칙 — VS Code settings.json 을
//! 그대로 가리켜도 된다).

use serde::Deserialize;

/// 엔진 식별자 — 원본 `EngineId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EngineId {
    #[default]
    OpenaiCompat,
    Anthropic,
}

impl EngineId {
    pub fn as_str(self) -> &'static str {
        match self {
            EngineId::OpenaiCompat => "openai-compat",
            EngineId::Anthropic => "anthropic",
        }
    }
}

impl std::fmt::Display for EngineId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for EngineId {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "openai-compat" => Ok(EngineId::OpenaiCompat),
            "anthropic" => Ok(EngineId::Anthropic),
            other => Err(format!("unknown engine: {other}")),
        }
    }
}

/// 권한 모드 — 원본 `PermissionMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PermissionMode {
    ReadOnly,
    #[default]
    WorkspaceWrite,
    DangerFullAccess,
}

impl PermissionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            PermissionMode::ReadOnly => "readOnly",
            PermissionMode::WorkspaceWrite => "workspaceWrite",
            PermissionMode::DangerFullAccess => "dangerFullAccess",
        }
    }
}

impl std::str::FromStr for PermissionMode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // 손으로 고친 설정 파일을 위해 앞뒤 공백·대소문자는 봐준다(`"AUTO"`, `"ReadOnly"`).
        let t = s.trim();
        let is = |name: &str| t.eq_ignore_ascii_case(name);
        if is("readOnly") {
            Ok(PermissionMode::ReadOnly)
        } else if is("workspaceWrite") {
            Ok(PermissionMode::WorkspaceWrite)
        } else if is("dangerFullAccess") {
            Ok(PermissionMode::DangerFullAccess)
        } else {
            Err(format!("unknown permission mode: {s} (expected one of: readOnly, workspaceWrite, dangerFullAccess)"))
        }
    }
}

/// 실행 모드 — 원본 `mode`. 기본값은 `Run` 이다(plan/42 — 모든 권한을 허용하는 `Auto` 가 `default()` 로 새어 나오지 않게, plan/43 R-05).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunMode {
    Plan,
    Edit,
    MultiEdit,
    #[default]
    Run,
    Auto,
}

impl RunMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RunMode::Plan => "plan",
            RunMode::Edit => "edit",
            RunMode::MultiEdit => "multi-edit",
            RunMode::Run => "run",
            RunMode::Auto => "auto",
        }
    }
    /// AUTO · RUN 은 non-critical 승인 카드를 건너뛴다(원본 `SkipsNonCriticalCards`).
    /// RUN 은 삭제·민감 파일·작업공간 밖·위험 명령은 여전히 묻는다. 전부 건너뛰는 것은 [`Self::grants_all_permissions`].
    pub fn skips_non_critical_cards(self) -> bool {
        matches!(self, RunMode::Auto | RunMode::Run)
    }
    /// AUTO 는 모든 권한을 묻지 않고 허용한다 — 삭제·민감 파일·작업공간 밖·위험 명령·네트워크·MCP·화면 제어 포함
    /// (plan/42). 읽기 전용·계획 모드의 차단과 `ask_user_question` 질문은 이 모드에서도 유지된다.
    pub fn grants_all_permissions(self) -> bool {
        matches!(self, RunMode::Auto)
    }
}

impl std::str::FromStr for RunMode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // 손으로 고친 설정 파일을 위해 앞뒤 공백·대소문자는 봐준다(`"AUTO"`, `" run "`).
        match s.trim().to_ascii_lowercase().as_str() {
            "plan" => Ok(RunMode::Plan),
            "edit" => Ok(RunMode::Edit),
            "multi-edit" => Ok(RunMode::MultiEdit),
            "run" => Ok(RunMode::Run),
            "auto" => Ok(RunMode::Auto),
            _ => Err(format!("unknown run mode: {s} (expected one of: plan, edit, multi-edit, run, auto)")),
        }
    }
}

/// 언어 — 원본 `LanguageSetting` / `OutputLanguageSetting`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Language {
    #[default]
    Auto,
    Ko,
    En,
}

impl Language {
    pub fn as_str(self) -> &'static str {
        match self {
            Language::Auto => "auto",
            Language::Ko => "ko",
            Language::En => "en",
        }
    }
}

impl std::str::FromStr for Language {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "auto" => Ok(Language::Auto),
            "ko" => Ok(Language::Ko),
            "en" => Ok(Language::En),
            other => Err(format!("unknown language: {other}")),
        }
    }
}

/// 점 표기 키를 중첩 구조로 편다 — help 가 광고하는 경로 (`dotted keys`).
/// VS Code settings.json 은 `"connectCode.runtime.maxIterations": 30` 처럼 평면 키로 쓰인다.
/// 이미 중첩으로 쓰여 있으면 그대로 병합해 두고(원본 규약), 점 박힌 키만 편다.
pub fn expand_dotted_keys(v: &mut serde_json::Value) {
    let serde_json::Value::Object(map) = v else { return };
    if !map.keys().any(|k| k.contains('.')) {
        return;
    }
    let mut out: serde_json::Map<String, serde_json::Value> = serde_json::Map::new();
    // 1) 일반(비-점표기) 키를 먼저 넣어 중첩 객체와 점표기 키가 충돌 없이 병합되게 한다.
    let taken = std::mem::take(map);
    let mut dotted = Vec::new();
    for (k, val) in taken {
        if k.contains('.') {
            dotted.push((k, val));
        } else {
            out.insert(k, val);
        }
    }
    for (k, val) in dotted {
        let mut cursor = &mut out;
        let segs: Vec<&str> = k.split('.').collect();
        for seg in &segs[..segs.len() - 1] {
            let entry = cursor
                .entry(seg.to_string())
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
            if !entry.is_object() {
                *entry = serde_json::Value::Object(serde_json::Map::new());
            }
            cursor = entry.as_object_mut().expect("dotted key segment");
        }
        cursor.insert(segs[segs.len() - 1].to_string(), val);
    }
    *map = out;
}

/// 설정 JSON 정규화 — VS Code 내보내기 봉투(`type: "connect-code-settings"`), 점 표기 키(`a.b.c`),
/// `connectCode` 래퍼를 풀고, 동일 기능을 가리키는 별칭 설정 키들을 양방향 동기화한다.
pub fn normalize_settings_value(v: &mut serde_json::Value) {
    if v.get("type").and_then(|t| t.as_str()) == Some("connect-code-settings") {
        if let Some(inner) = v.get("settings").filter(|s| s.is_object()).cloned() {
            *v = inner;
        }
    }
    expand_dotted_keys(v);
    unwrap_connect_code(v);
    sync_aliased_setting_keys(v);
}

/// `connectCode` 객체를 벗긴다 — 그것만 있으면 안쪽이 설정 전체이고, 형제 키가 함께 있으면(VS Code 가 점 표기 키
/// `"connectCode.maxIterations"` 를 `baseUrl`·`model` 과 나란히 두는 경우) 형제를 **지우지 않고** 합친다.
/// 같은 키는 형제(최상위) 쪽이 이긴다 (plan/41 Q-07).
fn unwrap_connect_code(v: &mut serde_json::Value) {
    if v.get("connectCode").and_then(|c| c.as_object()).is_none() {
        return;
    }
    let only_wrapper = v
        .as_object()
        .map(|m| m.len() == 1 && m.contains_key("connectCode"))
        .unwrap_or(false);
    if only_wrapper {
        if let Some(inner) = v.get("connectCode").cloned() {
            *v = inner;
        }
    } else if let Some(serde_json::Value::Object(cc)) = v.as_object_mut().and_then(|m| m.remove("connectCode")) {
        if let Some(root) = v.as_object_mut() {
            for (k, val) in cc {
                root.entry(k).or_insert(val);
            }
        }
    }
    expand_dotted_keys(v);
}

/// 설정 파일의 수치 값 중 타입이 틀리거나 범위를 벗어난 것을 말로 돌려준다 (F-5). 값은 고치지 않는다 —
/// 읽는 쪽이 조용히 기본값으로 돌아가거나(`runtime.maxIterations:"abc"`), 그대로 서버에 나가던(`temperature:99`)
/// 것을 사용자가 알 수 있게 할 뿐이다. 점 표기 경로는 평면 키와 중첩 키를 모두 본다.
pub fn bad_setting_values(json: &serde_json::Value) -> Vec<String> {
    // (경로, 정수 여부, 최소, 최대) — 설정 편집기의 범위와 같다.
    const RULES: &[(&str, bool, f64, f64)] = &[
        ("maxIterations", true, 1.0, 100_000.0),
        ("runtime.maxIterations", true, 1.0, 100_000.0),
        ("temperature", false, 0.0, 2.0),
        ("generation.temperature", false, 0.0, 2.0),
        ("topP", false, 0.0, 1.0),
        ("generation.topP", false, 0.0, 1.0),
        ("maxTokens", true, 1.0, 10_000_000.0),
        ("generation.maxOutputTokens", true, 1.0, 10_000_000.0),
        ("maxContextFiles", true, 0.0, 10_000.0),
        ("requestTimeout", true, 1.0, 86_400.0),
        ("requestTimeoutMs", true, 1_000.0, 86_400_000.0),
    ];
    let mut out = Vec::new();
    for &(path, int_only, min, max) in RULES {
        let mut cur = json;
        for part in path.split('.') {
            cur = match cur.get(part) {
                Some(v) => v,
                None => {
                    cur = &serde_json::Value::Null;
                    break;
                }
            };
        }
        if cur.is_null() {
            continue;
        }
        match cur.as_f64() {
            None => out.push(format!("{path} = {cur} (숫자가 아님)")),
            Some(n) if int_only && n.fract() != 0.0 => out.push(format!("{path} = {n} (정수여야 함)")),
            Some(n) if n < min || n > max => out.push(format!("{path} = {n} ({min}~{max} 범위 밖)")),
            _ => {}
        }
    }
    out
}

/// 동일한 기능/설정을 담당하는 별칭 키들을 양방향 동기화해 어느 쪽으로 작성해도 동일하게 동작하게 한다.
pub fn sync_aliased_setting_keys(v: &mut serde_json::Value) {
    if !v.is_object() {
        return;
    }

    // 1. activeProfile <-> activeProfileId 및 profiles 항목의 id / label / name 정규화.
    let active_prof = v
        .get("activeProfile")
        .and_then(|x| x.as_str())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            v.get("activeProfileId")
                .and_then(|x| x.as_str())
                .filter(|s| !s.trim().is_empty())
        })
        .map(String::from);
    if let Some(ap) = active_prof {
        if v.get("activeProfile").and_then(|x| x.as_str()).unwrap_or("").is_empty() {
            v["activeProfile"] = serde_json::Value::String(ap.clone());
        }
        if v.get("activeProfileId").and_then(|x| x.as_str()).unwrap_or("").is_empty() {
            v["activeProfileId"] = serde_json::Value::String(ap);
        }
    }
    if let Some(profiles) = v.get_mut("profiles").and_then(|p| p.as_array_mut()) {
        for p in profiles.iter_mut() {
            let canonical = p
                .get("name")
                .and_then(|x| x.as_str())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| p.get("id").and_then(|x| x.as_str()).filter(|s| !s.trim().is_empty()))
                .or_else(|| p.get("label").and_then(|x| x.as_str()).filter(|s| !s.trim().is_empty()))
                .map(String::from);
            if let Some(nm) = canonical {
                if p.get("name").and_then(|x| x.as_str()).unwrap_or("").is_empty() {
                    p["name"] = serde_json::Value::String(nm.clone());
                }
                if p.get("id").and_then(|x| x.as_str()).unwrap_or("").is_empty() {
                    p["id"] = serde_json::Value::String(nm.clone());
                }
                if p.get("label").and_then(|x| x.as_str()).unwrap_or("").is_empty() {
                    p["label"] = serde_json::Value::String(nm);
                }
            }
        }
    }

    // 2. secondBrain: retrieval.mode <-> retrievalMode, compile.extractEntities <-> extractEntities.
    if v.get("secondBrain").and_then(|s| s.as_object()).is_some() {
        let mode = v
            .pointer("/secondBrain/retrievalMode")
            .and_then(|x| x.as_str())
            .or_else(|| v.pointer("/secondBrain/retrieval/mode").and_then(|x| x.as_str()))
            .map(String::from);
        if let Some(m) = mode {
            if v.pointer("/secondBrain/retrievalMode").is_none() {
                v["secondBrain"]["retrievalMode"] = serde_json::Value::String(m.clone());
            }
            if v.pointer("/secondBrain/retrieval/mode").is_none() {
                if !v["secondBrain"]["retrieval"].is_object() {
                    v["secondBrain"]["retrieval"] = serde_json::json!({});
                }
                v["secondBrain"]["retrieval"]["mode"] = serde_json::Value::String(m);
            }
        }
        let extract = v
            .pointer("/secondBrain/extractEntities")
            .and_then(|x| x.as_bool())
            .or_else(|| v.pointer("/secondBrain/compile/extractEntities").and_then(|x| x.as_bool()));
        if let Some(ex) = extract {
            if v.pointer("/secondBrain/extractEntities").is_none() {
                v["secondBrain"]["extractEntities"] = serde_json::Value::Bool(ex);
            }
            if v.pointer("/secondBrain/compile/extractEntities").is_none() {
                if !v["secondBrain"]["compile"].is_object() {
                    v["secondBrain"]["compile"] = serde_json::json!({});
                }
                v["secondBrain"]["compile"]["extractEntities"] = serde_json::Value::Bool(ex);
            }
        }
    }

    // 3. hooks.contextInjection: injectReadme <-> includeReadme.
    let readme_inj = v
        .pointer("/hooks/contextInjection/injectReadme")
        .and_then(|x| x.as_bool())
        .or_else(|| v.pointer("/hooks/contextInjection/includeReadme").and_then(|x| x.as_bool()));
    if let Some(flag) = readme_inj {
        if v.pointer("/hooks/contextInjection/injectReadme").is_none() {
            v["hooks"]["contextInjection"]["injectReadme"] = serde_json::Value::Bool(flag);
        }
        if v.pointer("/hooks/contextInjection/includeReadme").is_none() {
            v["hooks"]["contextInjection"]["includeReadme"] = serde_json::Value::Bool(flag);
        }
    }

    // 4. runtime: maxBashCallsPerRun <-> maxShellCallsPerRun.
    let shell_cap = v
        .pointer("/runtime/maxBashCallsPerRun")
        .and_then(|x| x.as_u64())
        .or_else(|| v.pointer("/runtime/maxShellCallsPerRun").and_then(|x| x.as_u64()));
    if let Some(cap) = shell_cap {
        if v.pointer("/runtime/maxBashCallsPerRun").is_none() {
            v["runtime"]["maxBashCallsPerRun"] = serde_json::json!(cap);
        }
        if v.pointer("/runtime/maxShellCallsPerRun").is_none() {
            v["runtime"]["maxShellCallsPerRun"] = serde_json::json!(cap);
        }
    }

    // 5. smartRouter <-> smartRouting.
    mirror_object_pair(v, "smartRouter", "smartRouting");

    // 6. verification <-> completionVerification.
    mirror_object_pair(v, "verification", "completionVerification");

    // 7. contextWindow.compaction <-> compaction.
    if let Some(cw_comp) = v.pointer("/contextWindow/compaction").filter(|x| x.is_object()).cloned() {
        if !v.get("compaction").map(|x| x.is_object()).unwrap_or(false) {
            v["compaction"] = cw_comp;
        }
    } else if let Some(top_comp) = v.get("compaction").filter(|x| x.is_object()).cloned() {
        if v.pointer("/contextWindow/compaction").is_none() {
            if !v.get("contextWindow").map(|x| x.is_object()).unwrap_or(false) {
                v["contextWindow"] = serde_json::json!({});
            }
            v["contextWindow"]["compaction"] = top_comp;
        }
    }

    // 8. integrations.plugins <-> plugins.
    if let Some(int_plug) = v.pointer("/integrations/plugins").filter(|x| x.is_object()).cloned() {
        if !v.get("plugins").map(|x| x.is_object()).unwrap_or(false) {
            v["plugins"] = int_plug;
        }
    } else if let Some(top_plug) = v.get("plugins").filter(|x| x.is_object()).cloned() {
        if v.pointer("/integrations/plugins").is_none() {
            if !v.get("integrations").map(|x| x.is_object()).unwrap_or(false) {
                v["integrations"] = serde_json::json!({});
            }
            v["integrations"]["plugins"] = top_plug;
        }
    }

    // 8b. contextTokens -> contextWindow.maxTokens.
    if let Some(ct) = v.get("contextTokens").and_then(|x| x.as_u64()).filter(|&n| n >= 2_048) {
        if v.pointer("/contextWindow/maxTokens").is_none() {
            if !v.get("contextWindow").map(|x| x.is_object()).unwrap_or(false) {
                v["contextWindow"] = serde_json::json!({});
            }
            v["contextWindow"]["maxTokens"] = serde_json::json!(ct);
        }
    }

    // 9. integrations.mcp <-> mcp & mcpServers 통합.
    let parsed_mcp = crate::mcp::McpManager::from_settings(v);
    let has_any_mcp_source = v.get("mcp").is_some()
        || v.get("mcpServers").is_some()
        || v.pointer("/integrations/mcp").is_some();
    if has_any_mcp_source && !parsed_mcp.configs().is_empty() && v.pointer("/integrations/mcp/servers").is_none() {
        if !v.get("integrations").map(|x| x.is_object()).unwrap_or(false) {
            v["integrations"] = serde_json::json!({});
        }
        if !v["integrations"].get("mcp").map(|x| x.is_object()).unwrap_or(false) {
            v["integrations"]["mcp"] = serde_json::json!({ "enabled": true });
        }
        if let Ok(arr) = serde_json::to_value(parsed_mcp.configs()) {
            v["integrations"]["mcp"]["servers"] = arr;
        }
    }

    // 10. VS Code `compatibility.claudeCompat` -> `integrations.claudeCompat`.
    if let Some(compat_cc) = v.pointer("/compatibility/claudeCompat").filter(|x| x.is_object()).cloned() {
        if !v.get("integrations").map(|x| x.is_object()).unwrap_or(false) {
            v["integrations"] = serde_json::json!({});
        }
        if let Some(target_cc) = v["integrations"].get_mut("claudeCompat").and_then(|x| x.as_object_mut()) {
            if let Some(src_obj) = compat_cc.as_object() {
                for (k, val) in src_obj {
                    target_cc.entry(k.clone()).or_insert_with(|| val.clone());
                }
            }
        } else {
            v["integrations"]["claudeCompat"] = compat_cc;
        }
    }

    // 11. 최상위 `brainPath` -> `secondBrain.path`.
    if let Some(bp) = v.get("brainPath").and_then(|x| x.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string) {
        let cur_empty = v.pointer("/secondBrain/path").and_then(|x| x.as_str()).map(str::trim).unwrap_or("").is_empty();
        if cur_empty {
            if !v.get("secondBrain").map(|x| x.is_object()).unwrap_or(false) {
                v["secondBrain"] = serde_json::json!({});
            }
            v["secondBrain"]["path"] = serde_json::json!(bp);
        }
    }

    // 12. 탐색기의 "경로로 복사"는 따옴표를 붙인다 — 붙은 채로는 폴더를 찾지 못한다.
    if let Some(path) = v.pointer_mut("/secondBrain/path") {
        if let Some(clean) = path.as_str().map(|p| unquote_path(p).to_string()) {
            *path = clean.into();
        }
    }
}

fn unquote_path(p: &str) -> &str {
    // `"` 는 Windows 경로에 쓸 수 없어 한쪽만 있어도 벗기고, `'` 는 폴더 이름일 수 있어 짝일 때만 벗긴다.
    let p = p.trim().trim_matches('"').trim();
    p.strip_prefix('\'').and_then(|rest| rest.strip_suffix('\'')).unwrap_or(p).trim()
}

fn mirror_object_pair(v: &mut serde_json::Value, a: &str, b: &str) {
    let a_obj = v.get(a).filter(|x| x.is_object()).cloned();
    let b_obj = v.get(b).filter(|x| x.is_object()).cloned();
    match (a_obj, b_obj) {
        (Some(ao), None) => {
            v[b] = ao;
        }
        (None, Some(bo)) => {
            v[a] = bo;
        }
        (Some(serde_json::Value::Object(ao)), Some(serde_json::Value::Object(bo))) => {
            let mut merged = bo.clone();
            for (k, val) in ao {
                merged.insert(k, val);
            }
            v[a] = serde_json::Value::Object(merged.clone());
            v[b] = serde_json::Value::Object(merged);
        }
        _ => {}
    }
}

/// 설정 파일의 핵심 필드. `#[serde(default)]` 로 누락된 키는 기본값을 쓴다.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
struct FileSettings {
    engine: Option<String>,
    #[serde(rename = "baseUrl", alias = "base_url")]
    base_url: Option<String>,
    model: Option<String>,
    #[serde(rename = "apiKey", alias = "api_key")]
    api_key: Option<String>,
    #[serde(rename = "permissionMode", alias = "permission_mode")]
    permission_mode: Option<String>,
    mode: Option<String>,
    #[serde(rename = "outputLanguage", alias = "output_language")]
    output_language: Option<String>,
    language: Option<String>,
    #[serde(rename = "maxIterations", alias = "max_iterations")]
    max_iterations: Option<u32>,
    temperature: Option<f64>,
    #[serde(rename = "maxTokens", alias = "max_tokens")]
    max_tokens: Option<u32>,
    #[serde(rename = "maxContextFiles", alias = "max_context_files")]
    max_context_files: Option<u32>,
    #[serde(rename = "stubMode", alias = "stub_mode")]
    stub_mode: Option<String>,
    #[serde(rename = "topP", alias = "top_p")]
    top_p: Option<f64>,
    #[serde(rename = "topK", alias = "top_k")]
    top_k: Option<u64>,
    #[serde(rename = "reasoningEffort", alias = "reasoning_effort")]
    reasoning_effort: Option<String>,
    think: Option<String>,
}

impl Default for FileSettings {
    fn default() -> Self {
        FileSettings {
            engine: None,
            base_url: None,
            model: None,
            api_key: None,
            permission_mode: None,
            mode: None,
            output_language: None,
            language: None,
            max_iterations: None,
            temperature: None,
            max_tokens: None,
            max_context_files: None,
            stub_mode: None,
            top_p: None,
            top_k: None,
            reasoning_effort: None,
            think: None,
        }
    }
}

/// 해석된 설정 — 플래그 · 파일 · 환경 · 기본값을 합친 최종 값.
#[derive(Debug, Clone)]
pub struct Settings {
    /// `--yes` — 위임한 하위 에이전트에게 전달한다(설정 파일 값이 아니라 실행 인자).
    pub assume_yes: bool,
    pub engine: EngineId,
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    pub permission_mode: PermissionMode,
    pub mode: RunMode,
    pub output_language: Language,
    pub language: Language,
    pub max_iterations: u32,
    pub temperature: f64,
    pub max_tokens: u32,
    pub max_tokens_explicit: bool,
    pub max_context_files: u32,
    /// 생성 파라미터 (L-14) — 값이 **있을 때만** 요청 본문에 실린다 (원본 규칙).
    pub top_p: Option<f64>,
    pub top_k: Option<u64>,
    /// `low` · `medium` · `high` · `max` — 원본 `reasoning_effort`.
    pub reasoning_effort: Option<String>,
    /// Think 모드 — `off` 빈 칸 = 꺼짐, `on` · `think` = 켬, 레벨 문자열이면 그 레벨.
    pub think: String,
    /// `permissions.nonInteractive.defaultAction` — 원본 설치 기본값은 `auto` 다
    /// (package.json L493·settingsRegistry L212 실측). 비대화형에서 non-critical 을
    /// 어떻게 처리할지 결정한다 (deny · auto · fail-fast).
    pub default_action: String,
    /// HTTP 요청 타임아웃 (ms) — 원본 `requestTimeout`(초) / `requestTimeoutMs`. 기본 120s.
    pub request_timeout_ms: u64,
    /// 원본 `--interactive-control-timeout` (기본 300000) — 카드 대기 상한. 원본은
    /// `CliHarness` 에서 읽어 프롬프터·질문 핸들러·렌더러에 넘긴다 (L676·L794).
    pub interactive_control_timeout_ms: u64,
    /// 스텁 모션 — `ask` 면 스텁이 `ask_user_question` 을 호출한다(하네스 질문 시나리오).
    pub stub_mode: String,
    /// 원본 설정 JSON — MCP(`integrations.mcp`)·검증(`verification`) 등 핵심 키 밖 설정을
    /// 모듈이 그대로 읽는다.
    pub raw: serde_json::Value,
    /// 설정 파일이 있는 폴더 — 프로필 전용 API 키를 나중에 찾을 때 본다(`profile_api_key`).
    pub secret_config_dir: Option<std::path::PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            assume_yes: false,
            engine: EngineId::OpenaiCompat,
            base_url: "http://127.0.0.1:8000/v1".into(),
            model: String::new(),
            api_key: None,
            permission_mode: PermissionMode::WorkspaceWrite,
            mode: RunMode::Run,
            output_language: Language::Auto,
            language: Language::Auto,
            max_iterations: 198,
            temperature: 0.7,
            max_tokens: 8192,
            max_tokens_explicit: false,
            max_context_files: 12,
            top_p: None,
            top_k: None,
            reasoning_effort: None,
            think: String::new(),
            default_action: "auto".into(),
            request_timeout_ms: 120_000,
            interactive_control_timeout_ms: 300_000,
            stub_mode: String::new(),
            raw: serde_json::Value::Null,
            secret_config_dir: None,
        }
    }
}

/// 정수 CLI 값 — 파서(`number_value`)는 `1500.0` 같은 실수 표기를 통과시키므로, 소비 쪽도 같은 규칙으로
/// 읽는다(U-5). 종전에는 `parse::<u64>()` 가 그 값을 조용히 버렸다. 음수·비유한 값은 `None`.
fn parse_whole_number(raw: &str) -> Option<u64> {
    let v: f64 = raw.trim().parse().ok()?;
    (v.is_finite() && v >= 0.0).then(|| v.floor().min(u64::MAX as f64) as u64)
}

/// 설정 파일(config.json)이 명시한 값의 스냅샷 — `.env`·환경변수가 덮어쓰지 못하게 되돌린다.
/// 키가 파일에 없으면 `None` 이라 환경변수 폴백이 그대로 적용된다.
struct FilePinned {
    mode: Option<RunMode>,
    permission_mode: Option<PermissionMode>,
    engine: Option<EngineId>,
    temperature: Option<f64>,
    max_iterations: Option<u32>,
    max_tokens: Option<(u32, bool)>,
    max_context_files: Option<u32>,
}

impl FilePinned {
    fn capture(s: &Settings) -> Self {
        let has = |k: &str| s.raw.get(k).is_some_and(|v| !v.is_null());
        let has2 = |a: &str, b: &str| has(a) || has(b);
        let hasp = |k: &str| s.raw_get(k).is_some_and(|v| !v.is_null());
        Self {
            mode: has("mode").then(|| s.mode),
            permission_mode: (has2("permissionMode", "permission_mode") || hasp("permissions.defaultMode")).then(|| s.permission_mode),
            engine: has("engine").then(|| s.engine),
            temperature: (has("temperature") || hasp("generation.temperature")).then(|| s.temperature),
            max_iterations: (has2("maxIterations", "max_iterations") || hasp("runtime.maxIterations")).then(|| s.max_iterations),
            max_tokens: (has2("maxTokens", "max_tokens") || hasp("generation.maxOutputTokens"))
                .then(|| (s.max_tokens, s.max_tokens_explicit)),
            max_context_files: has2("maxContextFiles", "max_context_files").then(|| s.max_context_files),
        }
    }

    fn restore(self, s: &mut Settings) {
        if let Some(v) = self.mode { s.mode = v; }
        if let Some(v) = self.permission_mode { s.permission_mode = v; }
        if let Some(v) = self.engine { s.engine = v; }
        if let Some(v) = self.temperature { s.temperature = v; }
        if let Some(v) = self.max_iterations { s.max_iterations = v; }
        if let Some((v, explicit)) = self.max_tokens {
            s.max_tokens = v;
            s.max_tokens_explicit = explicit;
        }
        if let Some(v) = self.max_context_files { s.max_context_files = v; }
    }
}

/// 설정 파일의 최상위 키 중 코드가 읽는 것. 여기에 없으면 "알 수 없는 설정 키(무시됨)"라고 알린다 —
/// 읽는 키를 빠뜨리면 맞는 설정을 지우라고 안내하게 되므로 `every_top_key_the_code_reads_is_known` 이 지킨다.
const KNOWN_TOP_KEYS: &[&str] = &[
    "engine", "baseUrl", "base_url", "server", "model", "apiKey", "api_key",
    "permissionMode", "permission_mode", "permissions", "mode",
    "outputLanguage", "output_language", "language",
    "requestTimeout", "requestTimeoutMs",
    "maxIterations", "max_iterations", "temperature", "maxTokens", "max_tokens",
    "maxContextFiles", "max_context_files", "topP", "top_p", "topK", "top_k",
    "reasoningEffort", "reasoning_effort", "think", "stubMode", "stub_mode",
    "generation", "anthropic", "smartRouter", "smartRouting",
    "runtime", "completionVerification", "ambiguityGate",
    "contextWindow", "compaction", "contextStore", "toolOutput", "retry",
    "outputVisibility", "goal", "plan", "planFirst",
    "backgroundTasks", "parallelAgents", "multiEdit",
    "integrations", "verification", "profiles", "activeProfile", "activeProfileId",
    "workspace", "recentWorkspaces",
    "telemetry", "otel", "mcp", "mcpServers", "plugins", "skills", "hooks", "tools", "lsp",
    "contextTokens", "grpc", "oauth", "calendar", "telegram", "firecrawl",
    "memory", "cowork", "secondBrain", "vision", "interactiveControlTimeoutMs",
    "sessions", "optional", "connectCode", "desktopUi", "promptLibrary",
    "compatibility", "agents", "brainPath", "logging", "run", "undo", "theme", "ui",
    // plan_skydive: 데스크톱 제어 설정과, 그 도구가 읽는 이미지 전송 정책.
    "desktop", "visionInput",
    "toolSearch", "subagents", "profile",
];

impl Settings {
    /// 점 표기 경로(예: `"contextWindow.maxTokens"`)로 `self.raw` 안의 값을 조회한다.
    pub fn raw_get(&self, dotted: &str) -> Option<&serde_json::Value> {
        let mut cur = &self.raw;
        for seg in dotted.split('.') {
            cur = cur.get(seg)?;
        }
        Some(cur)
    }

    /// `generation.*` · `runtime.maxIterations` — 설정 화면과 VS Code 설정이 쓰는 중첩 키.
    fn apply_nested_generation(&mut self) {
        if let Some(v) = self.raw_get("generation.temperature").and_then(|v| v.as_f64()) {
            self.temperature = v;
        }
        if let Some(v) = self.raw_get("generation.topP").and_then(|v| v.as_f64()) {
            self.top_p = Some(v);
        }
        if let Some(v) = self.raw_get("generation.topK").and_then(|v| v.as_u64()) {
            self.top_k = Some(v);
        }
        if let Some(v) = self.raw_get("generation.maxOutputTokens").and_then(|v| v.as_u64()) {
            if v > 0 {
                self.max_tokens = v as u32;
                self.max_tokens_explicit = true;
            }
        }
        if let Some(v) = self.raw_get("runtime.maxIterations").and_then(|v| v.as_u64()) {
            if v >= 1 {
                self.max_iterations = v.min(999) as u32;
            }
        }
    }

    pub fn raw_bool(&self, dotted: &str, default: bool) -> bool {
        self.raw_get(dotted).and_then(|v| v.as_bool()).unwrap_or(default)
    }

    pub fn raw_u64(&self, dotted: &str, default: u64) -> u64 {
        self.raw_get(dotted)
            .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64)))
            .unwrap_or(default)
    }

    pub fn raw_f64(&self, dotted: &str, default: f64) -> f64 {
        self.raw_get(dotted).and_then(|v| v.as_f64()).unwrap_or(default)
    }

    pub fn raw_str(&self, dotted: &str) -> Option<&str> {
        self.raw_get(dotted).and_then(|v| v.as_str())
    }

    /// 설정 파일을 읽고(없으면 공유 사용자 폴더 `Connect Code/config.json` 폴백), 환경변수·플래그로 보완한다.
    pub fn load(config_file: &Option<std::path::PathBuf>) -> anyhow::Result<Self> {
        Self::load_inner(config_file, true)
    }

    /// 조기 언어·모드 확인용 — 알 수 없는 최상위 키 경고를 중복 출력하지 않는다.
    pub fn load_silent(config_file: &Option<std::path::PathBuf>) -> anyhow::Result<Self> {
        Self::load_inner(config_file, false)
    }

    fn load_inner(config_file: &Option<std::path::PathBuf>, warn_unknown: bool) -> anyhow::Result<Self> {
        let mut s: Settings = Default::default();

        // 1) 설정 파일 (명시 파일 우선, 미지정 시 실제 운영/격리 데이터 루트의 공유 config.json 폴백)
        let resolved_config: Option<std::path::PathBuf> = match config_file {
            Some(p) => Some(p.clone()),
            None => {
                let allow_shared = !cfg!(test)
                    || std::env::var(crate::session::DATA_DIR_VAR)
                        .ok()
                        .map(|v| !v.trim().is_empty())
                        .unwrap_or(false);
                if allow_shared {
                    let shared = crate::session::shared_config_path();
                    if shared.is_file() { Some(shared) } else { None }
                } else {
                    None
                }
            }
        };
        if let Some(ref path) = resolved_config {
            if !path.is_file() {
                anyhow::bail!("설정 파일을 찾을 수 없습니다: {}", path.display());
            }
            {
                // UTF-16(메모장 · PowerShell 5 의 기본 저장)도 읽는다. 읽지 못하면 파일 이름을 말한다(35차 BUG-051).
                let bytes = std::fs::read(path)
                    .map_err(|e| anyhow::anyhow!("설정 파일을 읽을 수 없습니다: {} ({e})", path.display()))?;
                let raw = crate::tools::decode_file_with_meta(&bytes)
                    .map(|d| d.text)
                    .map_err(|e| anyhow::anyhow!("설정 파일을 읽을 수 없습니다: {} ({e})", path.display()))?;
                let raw = raw.trim_start_matches('\u{feff}');
                let mut json: serde_json::Value = serde_json::from_str(raw).map_err(|e| {
                    anyhow::anyhow!("설정 파일을 읽을 수 없습니다(형식이 깨졌을 수 있습니다): {}\n  ({})", path.display(), e)
                })?;
                if !json.is_object() {
                    anyhow::bail!("설정 파일 최상위는 JSON 객체여야 합니다: {}", path.display());
                }
                // VS Code 내보내기 봉투(`type: "connect-code-settings", settings: { ... }`) 자동 언래핑.
                if json.get("type").and_then(|v| v.as_str()) == Some("connect-code-settings") {
                    if let Some(inner) = json.get("settings").filter(|v| v.is_object()).cloned() {
                        json = inner;
                    }
                }
                // 점 표기 키 펼치기 — help 가 광고하는 경로 ("dotted keys").
                expand_dotted_keys(&mut json);
                // `connectCode.` 접두사 벗기기 — 원본과 같은 규칙. 펼치기 **뒤**에 한다:
                // VS Code 는 접두사를 점 표기 키의 일부로 쓴(`"connectCode.maxIterations": 30`)며,
                // 펼치기 전에는 그 키가 최상위 `connectCode` 객체가 아니어서 get() 이 못 잡는다.
                unwrap_connect_code(&mut json);
                let fs: FileSettings = serde_json::from_value(json.clone()).map_err(|e| {
                    anyhow::anyhow!("설정 파일의 키가 설정 스키마와 맞지 않습니다: {}\n  ({})", path.display(), e)
                })?;
                // AGG-003: help 명세("Unread top-level keys are reported on stderr") — 오타 등 알 수 없는 최상위 키 경고.
                if warn_unknown {
                    if let Some(obj) = json.as_object() {
                        for k in obj.keys() {
                            if !KNOWN_TOP_KEYS.contains(&k.as_str()) {
                                eprintln!("connect-engine: 알 수 없는 설정 키(무시됨): {k}");
                            }
                        }
                    }
                }
                if warn_unknown {
                    for w in bad_setting_values(&json) {
                        eprintln!("connect-engine: 설정 값을 확인하세요(잘못된 값): {w}");
                    }
                }
                let mut json = json;
                sync_aliased_setting_keys(&mut json);
                s.raw = json;
                // 활성 프로필 (`profiles` + `activeProfileId`/`activeProfile`) 에서 연결 기본값 해석.
                // 최상위 `engine`/`baseUrl`/`model` 이 있으면 아래에서 덮어쓴다.
                if let Some(profiles) = s.raw.get("profiles").and_then(|v| v.as_array()) {
                    let active_id = s
                        .raw
                        .get("activeProfileId")
                        .or_else(|| s.raw.get("activeProfile"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let chosen = profiles
                        .iter()
                        .find(|p| {
                            !active_id.is_empty()
                                && (p["id"].as_str() == Some(active_id)
                                    || p["name"].as_str() == Some(active_id)
                                    || p["label"].as_str() == Some(active_id))
                        })
                        .or_else(|| profiles.first());
                    if let Some(p) = chosen {
                        if let Some(e) = p["engine"].as_str().and_then(|x| x.parse::<EngineId>().ok()) {
                            s.engine = e;
                        }
                        if let Some(u) = p["baseUrl"].as_str().filter(|u| !u.trim().is_empty()) {
                            s.base_url = u.to_string();
                        }
                        if let Some(m) = p["model"].as_str() {
                            s.model = m.to_string();
                        }
                    }
                }
                // 중첩 VS Code 설정 키 해석 (`generation.*`, `runtime.*`, `requestTimeout`, `permissions.*`).
                if let Some(ms) = s.raw_get("requestTimeoutMs").and_then(|v| v.as_u64()) {
                    if ms >= 1_000 {
                        s.request_timeout_ms = ms;
                    }
                } else if let Some(secs) = s.raw_get("requestTimeout").and_then(|v| v.as_u64()) {
                    if secs >= 1 {
                        s.request_timeout_ms = secs.saturating_mul(1_000);
                    }
                }
                // 18차 QA(2026-12-04, E-02): `interactiveControlTimeoutMs` 는 `KNOWN_TOP_KEYS`
                // 에 있어 "알 수 없는 키" 경고는 피했지만, 이 값을 실제로 읽어 쓰는 코드가
                // 전혀 없었다(CLI 플래그 `--interactive-control-timeout` 쪽만 반영됨) — 설정
                // 파일로는 원천적으로 바꿀 수 없었다. `raw_get` 으로 실제로 읽어 적용한다.
                if let Some(ms) = s.raw_get("interactiveControlTimeoutMs").and_then(|v| v.as_u64()) {
                    if ms >= 1 {
                        s.interactive_control_timeout_ms = ms;
                    }
                }
                if let Some(v) = s.raw_str("permissions.defaultMode") {
                    if let Ok(pm) = v.parse::<PermissionMode>() {
                        s.permission_mode = pm;
                    }
                }
                // 원본 `Settings.ts` L127 — 설정 키 `permissions.nonInteractive.defaultAction`.
                // 설치 기본값은 `auto` (package.json L493 실측); 그 밖의 값은 기본값으로 돌아간다.
                if let Some(v) = s.raw_str("permissions.nonInteractive.defaultAction") {
                    if matches!(v, "deny" | "auto" | "fail-fast") {
                        s.default_action = v.to_string();
                    }
                }
                if let Some(v) = fs.engine {
                    s.engine = v
                        .parse::<EngineId>()
                        .map_err(|e| anyhow::anyhow!(e))?;
                }
                if let Some(v) = fs.base_url {
                    s.base_url = v;
                }
                if let Some(v) = fs.model {
                    s.model = v;
                }
                if let Some(v) = fs.api_key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty()) {
                    s.api_key = Some(v);
                }
                if let Some(v) = fs.permission_mode {
                    s.permission_mode = v
                        .parse::<PermissionMode>()
                        .map_err(|e| anyhow::anyhow!(e))?;
                }
                if let Some(v) = fs.mode {
                    s.mode = v.parse::<RunMode>().map_err(|e| anyhow::anyhow!(e))?;
                }
                if let Some(v) = fs.output_language {
                    s.output_language = v
                        .parse::<Language>()
                        .map_err(|e| anyhow::anyhow!(e))?;
                }
                if let Some(v) = fs.language {
                    s.language = v.parse::<Language>().map_err(|e| anyhow::anyhow!(e))?;
                }
                if let Some(v) = fs.max_iterations {
                    s.max_iterations = v;
                }
                if let Some(v) = fs.temperature {
                    s.temperature = v;
                }
                if let Some(v) = fs.max_tokens {
                    s.max_tokens = v;
                    s.max_tokens_explicit = true;
                }
                if let Some(v) = fs.max_context_files {
                    s.max_context_files = v;
                }
                if let Some(v) = fs.stub_mode {
                    s.stub_mode = v;
                }
                if let Some(v) = fs.top_p {
                    s.top_p = Some(v);
                }
                if let Some(v) = fs.top_k {
                    s.top_k = Some(v);
                }
                // 설정 화면이 쓰는 중첩 키가 같은 뜻의 옛 최상위 키보다 앞선다 (BUG-801).
                s.apply_nested_generation();
                if let Some(v) = fs.reasoning_effort {
                    s.reasoning_effort = Some(v);
                }
                if let Some(v) = fs.think {
                    s.think = v;
                } else if s.raw_get("hooks.thinkMode.enabled").and_then(|v| v.as_bool()) == Some(false) {
                    s.think = "off".to_string();
                }
            }
        }

        // 2) SecretStore — 설정 파일에 키가 없으면 시크릿 저장소(`.connect-code/secrets.json` · 공유 `secrets.json`)에서 읽는다.
        // 프로세스의 현재 폴더는 여기서 보지 않는다 — `--cwd` 를 아직 모르는 단계다. `apply_cli` 가 `--cwd` 가 없을 때 본다.
        s.resolve_secret_api_key_with(&resolved_config, &None, false);
        // 3) 환경변수 — 원본과 같은 우선순위: **설정 파일·시크릿 저장소가 앞, 환경변수(.env 포함)는 폴백**.
        let default_url = Settings::default().base_url;
        let from_file = (s.api_key.clone(), s.base_url.clone(), s.model.clone());
        // M-4: 설정 파일이 **명시한** 값은 `.env`·환경변수보다 앞선다(Flags > config > env > defaults).
        let pinned = FilePinned::capture(&s);
        crate::env_vars::apply_env_vars(&mut s);
        pinned.restore(&mut s);
        if let Some(k) = from_file.0 {
            s.api_key = Some(k);
        }
        // 앱이 첫 실행 때 기본 주소를 config.json 에 스스로 적으므로, 기본 주소와 같은 파일 값은 '지정 안 함'으로 보고 `.env` 를 따른다.
        if from_file.1 != default_url {
            s.base_url = from_file.1;
        }
        if !from_file.2.is_empty() {
            s.model = from_file.2;
        }

        // 4) 스키마 검증 (Phase 4-3) — 원본 `SchemaValidator`(타입·범위·열거).
        //    잘못된 값을 조용히 삼키지 않고 stderr 에 경고한다.
        //    최상위 열거(engine·mode·permissionMode) 는 위 파싱에서 이미 죽으므로 여기서
        //    도달하지 않는다 — 실제로 걸리는 것은 중첩 숫자 범위(runtime·contextWindow·
        //    contextStore) 이고, 그 값은 `raw` 를 읽는 모듈이 기본값으로 폴백한다.
        // shortcut: 경고만 내고 값은 그대로 둔다(모듈 폴백에 의존) — 범위 복원을 하려면
        // schema 의 상한 표를 키 경로와 연결해야 한다. 그 필요성이 확인되면 확장.
        let schema = crate::schema::SettingsSchema::from_value(&s.raw);
        let report = crate::schema::validate(&schema);
        for e in &report.errors {
            eprintln!("connect-engine: 설정 경고 — {e}");
        }

        // N-05: 훅·MCP 승인 되살리기 스위치(기본 꺼짐).
        crate::exec_trust::sync_require_exec_approval(&s.raw);

        Ok(s)
    }

    /// 설치 기본값 — 원본 `InstallationDefaults`.
    /// 설정 파일이 없으면 기본값으로 생성한다. 이미 있으면 그대로(덮어쓰지 않음).
    /// 반환: `true` = 새로 생성, `false` = 이미 존재.
    pub fn ensure_installed(config_path: &std::path::Path) -> bool {
        if config_path.is_file() {
            return false;
        }
        if let Some(parent) = config_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let s = Settings::default();
        // 기본값 JSON — `connectCode` 접두사 없이.
        let json = serde_json::json!({
            "engine": s.engine.as_str(),
            "baseUrl": s.base_url,
            "model": s.model,
            "permissionMode": s.permission_mode.as_str(),
            "mode": s.mode.as_str(),
            "maxIterations": s.max_iterations,
            "temperature": s.temperature,
            "maxTokens": s.max_tokens,
            "maxContextFiles": s.max_context_files,
        });
        match serde_json::to_string_pretty(&json) {
            Ok(raw) => std::fs::write(config_path, raw).is_ok(),
            Err(_) => false,
        }
    }

    /// 플래그 값이 있으면 덮어쓴다(빈 값은 무시 — 원본 `ToFlagPairs` 규칙).
    pub fn apply_flag(&mut self, key: &str, value: &Option<String>) {
        if let Some(v) = value {
            let v = v.trim();
            if v.is_empty() {
                return;
            }
            match key {
                "engine" => self.engine = v.parse().unwrap_or(self.engine),
                "base-url" => self.base_url = v.to_string(),
                "model" => self.model = v.to_string(),
                "permission-mode" => self.permission_mode = v.parse().unwrap_or(self.permission_mode),
                "mode" => self.mode = v.parse().unwrap_or(self.mode),
                "output-language" => self.output_language = v.parse().unwrap_or(self.output_language),
                "language" => self.language = v.parse().unwrap_or(self.language),
                "think" => self.think = v.to_string(),
                "reasoning-effort" => self.reasoning_effort = Some(v.to_string()),
                _ => {}
            }
        }
    }

    /// `--profile <id-or-label>` (또는 `CONNECT_CODE_PROFILE`) 의 서버 설정과 전용 키를 적용한다.
    /// `apply_cli` 보다 먼저 부른다 — 함께 준 `--base-url` · `--model` 이 앞선다.
    ///
    /// 없는 프로필을 `--profile` 로 지정하면 실패한다. 조용히 기본 서버로 실행하지 않는다(BUG-013).
    pub fn select_profile(&mut self, a: &crate::args::CliArgs) -> anyhow::Result<()> {
        let from_env = std::env::var(PROFILE_ENV).ok().filter(|v| !v.trim().is_empty());
        let Some(wanted) = a.profile.clone().or_else(|| from_env.clone()) else {
            return Ok(());
        };
        let wanted = wanted.trim().to_string();
        let profiles = self.raw.get("profiles").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        let named = |p: &serde_json::Value| ["id", "name", "label"].iter().any(|k| p[*k].as_str() == Some(wanted.as_str()));
        let Some(profile) = profiles.iter().find(|p| named(p)) else {
            let known: Vec<&str> = profiles
                .iter()
                .filter_map(|p| p["name"].as_str().or_else(|| p["id"].as_str()))
                .collect();
            let message = format!(
                "프로필을 찾을 수 없습니다 / unknown profile: {wanted} (known: {})",
                if known.is_empty() { "none".to_string() } else { known.join(", ") }
            );
            if a.profile.is_none() {
                eprintln!("connect-engine: {PROFILE_ENV} — {message}");
                return Ok(());
            }
            anyhow::bail!(message);
        };
        if let Some(e) = profile["engine"].as_str().and_then(|x| x.parse::<EngineId>().ok()) {
            self.engine = e;
        }
        if let Some(u) = profile["baseUrl"].as_str().filter(|u| !u.trim().is_empty()) {
            self.base_url = u.to_string();
        }
        if let Some(m) = profile["model"].as_str() {
            self.model = m.to_string();
        }
        let id = ["id", "name", "label"]
            .iter()
            .find_map(|k| profile[*k].as_str())
            .unwrap_or(wanted.as_str())
            .to_string();
        self.raw["activeProfile"] = serde_json::Value::String(id.clone());
        self.raw["activeProfileId"] = serde_json::Value::String(id);
        // 앞서 고른 키는 다른 프로필의 것일 수 있다 — 이 프로필 기준으로 다시 찾는다.
        let previous = self.api_key.take();
        self.resolve_secret_api_key(&a.config, &a.cwd);
        if self.api_key.is_none() {
            let in_file = self.raw.get("apiKey").and_then(|v| v.as_str()).map(str::to_string);
            let from_environment = std::env::var(API_KEY_ENV).ok();
            self.api_key = in_file
                .or(from_environment)
                .filter(|k| !k.trim().is_empty() && previous.as_deref() == Some(k.trim()));
        }
        Ok(())
    }

    pub fn apply_cli(&mut self, a: &crate::args::CliArgs) {
        self.apply_flag("engine", &a.engine);
        // U-1: `--server` 는 `--base-url` 의 별칭이라고 도움말이 알리지만 읽는 곳이 없어 값이 통째로 무시됐다.
        // 둘 다 주면 `--base-url` 이 이긴다.
        let base_url = a.base_url.clone().or_else(|| a.server.clone());
        self.apply_flag("base-url", &base_url);
        self.apply_flag("model", &a.model);
        self.apply_flag("permission-mode", &a.permission_mode);
        self.apply_flag("mode", &a.mode);
        self.apply_flag("output-language", &a.output_language);
        self.apply_flag("think", &a.think);
        self.apply_flag("reasoning-effort", &a.reasoning_effort);
        if let Some(v) = &a.top_p {
            if let Ok(v) = v.parse::<f64>() {
                self.top_p = Some(v);
            }
        }
        if let Some(v) = &a.top_k {
            if let Some(v) = parse_whole_number(v) {
                self.top_k = Some(v);
            }
        }
        // help 가 광고하는 플래그 — 값이 오면 기존 소비처로 보낸다 (원본과 같은 자리).
        if let Some(v) = &a.max_iterations {
            if let Some(v) = parse_whole_number(v) {
                self.max_iterations = v.min(u32::MAX as u64) as u32;
            }
        }
        if let Some(v) = &a.temperature {
            if let Ok(v) = v.parse::<f64>() {
                self.temperature = v;
            }
        }
        // help 가 광고하는 플래그 — 값이 오면 기존 소비처로 보낸다 (원본과 같은 자리).
        if let Some(v) = &a.interactive_control_timeout {
            if let Some(v) = parse_whole_number(v) {
                self.interactive_control_timeout_ms = v;
            }
        }
        if let Some(v) = &a.timeout {
            // 소수도 받는다 — 정수만 읽으면 `--timeout 2.5` 가 조용히 무시된다.
            if let Ok(secs) = v.trim().parse::<f64>() {
                if secs > 0.0 {
                    self.request_timeout_ms = (secs.max(1.0) * 1_000.0).min(u64::MAX as f64) as u64;
                }
            }
        }
        if let Some(v) = &a.auto_continue_until_complete {
            let enabled = v.trim().eq_ignore_ascii_case("true");
            if !self.raw.is_object() {
                self.raw = serde_json::json!({});
            }
            if !self.raw.get("runtime").map(|r| r.is_object()).unwrap_or(false) {
                self.raw["runtime"] = serde_json::json!({});
            }
            self.raw["runtime"]["autoContinueUntilComplete"] = serde_json::json!(enabled);
        }
        if let Some(v) = &a.max_auto_continues {
            if let Some(n) = parse_whole_number(&v) {
                if !self.raw.is_object() {
                    self.raw = serde_json::json!({});
                }
                if !self.raw.get("runtime").map(|r| r.is_object()).unwrap_or(false) {
                    self.raw["runtime"] = serde_json::json!({});
                }
                self.raw["runtime"]["maxAutoContinues"] = serde_json::json!(n);
            }
        }
        let ctx_raw = a.context_tokens.clone().or_else(|| {
            std::env::var("CONNECT_CODE_CONTEXT_TOKENS")
                .ok()
                .filter(|v| !v.trim().is_empty())
        });
        if let Some(v) = ctx_raw {
            if let Some(n) = parse_whole_number(&v) {
                let clamped = n.clamp(2_048, 2_000_000);
                if !self.raw.is_object() {
                    self.raw = serde_json::json!({});
                }
                if !self.raw.get("contextWindow").map(|r| r.is_object()).unwrap_or(false) {
                    self.raw["contextWindow"] = serde_json::json!({});
                }
                self.raw["contextWindow"]["maxTokens"] = serde_json::json!(clamped);
            }
        }
        // `--cwd` 또는 `--config` 인자로 시크릿 저장소 위치가 구체화되었을 수 있으므로 다시 확인한다.
        self.resolve_secret_api_key(&a.config, &a.cwd);
    }

    /// `name` 이 지금 쓰는(활성) 서버 프로필을 가리키는가 — `load` 와 같은 규칙(id·이름·라벨, 없으면 첫 항목).
    /// 활성 프로필은 저장해 둔 항목이 아니라 지금의 유효 설정(`engine`·`base_url`·`model`)이 정본이다: 화면에서
    /// 고른 모델은 최상위 키에만 남을 수 있다.
    pub fn is_active_profile(&self, name: &str) -> bool {
        let text = |v: &'_ serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(str::to_string);
        let named = |p: &serde_json::Value, want: &str| ["id", "name", "label"].iter().any(|k| p[*k].as_str() == Some(want));
        let active = text(&self.raw, "activeProfileId").or_else(|| text(&self.raw, "activeProfile"));
        match self.raw.get("profiles").and_then(|v| v.as_array()).filter(|list| !list.is_empty()) {
            Some(list) => active
                .and_then(|a| list.iter().find(|p| named(p, &a)))
                .or_else(|| list.first())
                .is_some_and(|p| named(p, name)),
            // 프로필 목록이 없으면 화면이 만들어 보이는 항목 하나뿐이다.
            None => name == active.as_deref().unwrap_or("default"),
        }
    }

    /// 프로필 `name` 에 **전용으로** 저장한 API 키(`apiKey:<name>`). 공용 키는 돌려주지 않는다 — 다른 서버로
    /// 보내지 않기 위해서다. 하위 에이전트가 프로필을 골랐을 때 쓴다.
    pub fn profile_api_key(&self, name: &str, cwd: &std::path::Path) -> Option<String> {
        if name.trim().is_empty() {
            return None;
        }
        let workspace = self.raw.get("workspace").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
        let mut stores: Vec<SecretStore> = [Some(cwd.to_path_buf()), workspace.map(std::path::PathBuf::from), self.secret_config_dir.clone()]
            .iter()
            .flatten()
            .map(|d| SecretStore::load(d))
            .collect();
        // 시험은 데이터 루트가 격리돼 있을 때만 공용 저장소를 본다(`resolve_secret_api_key_with` 와 같은 조건).
        if !cfg!(test)
            || std::env::var(crate::session::DATA_DIR_VAR).ok().is_some_and(|v| !v.trim().is_empty())
        {
            stores.push(SecretStore::load_shared());
        }
        let key = profile_api_key_name(name);
        stores.iter().find_map(|s| s.get(&key).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()))
    }

    /// 설정 파일에 평문 `apiKey` 가 없을 때 `.connect-code/secrets.json`(`SecretStore`)에서 API 키를 찾는다.
    /// 탐색 순서:
    /// 1. CLI `--cwd` 경로
    /// 2. 설정 파일의 `"workspace"` 경로 (`connect-desktop` 이 저장한 작업공간)
    /// 3. `--config` 파일의 부모 디렉터리 (`%APPDATA%/connect-code`)
    /// 4. 현재 프로세스 작업 디렉터리 (`current_dir`) — `--cwd` 가 없을 때만
    pub fn resolve_secret_api_key(
        &mut self,
        config_file: &Option<std::path::PathBuf>,
        cwd: &Option<std::path::PathBuf>,
    ) {
        self.resolve_secret_api_key_with(config_file, cwd, cwd.is_none());
    }

    fn resolve_secret_api_key_with(
        &mut self,
        config_file: &Option<std::path::PathBuf>,
        cwd: &Option<std::path::PathBuf>,
        include_process_cwd: bool,
    ) {
        if let Some(parent) = config_file.as_ref().and_then(|c| c.parent()).filter(|p| !p.as_os_str().is_empty()) {
            self.secret_config_dir = Some(parent.to_path_buf());
        }
        if self
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .is_some()
        {
            return;
        }
        let mut candidates: Vec<std::path::PathBuf> = Vec::new();
        if let Some(c) = cwd {
            candidates.push(c.clone());
        }
        if let Some(ws) = self
            .raw
            .get("workspace")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            candidates.push(std::path::PathBuf::from(ws));
        }
        if let Some(cfg) = config_file {
            if let Some(parent) = cfg.parent() {
                if !parent.as_os_str().is_empty() {
                    candidates.push(parent.to_path_buf());
                }
            }
        }
        // B-01: `--cwd` 로 작업 폴더를 정했으면 프로세스의 현재 폴더는 그 실행과 무관하다 — 저장소를 읽으면
        // 그 폴더의 예전 `.connect-code/` 가 사용자 폴더로 복사되고 남의 폴더 키가 쓰일 수 있다.
        if include_process_cwd {
            if let Ok(cur) = std::env::current_dir() {
                candidates.push(cur);
            }
        }
        let active_profile: Option<String> = self
            .raw
            .get("activeProfile")
            .or_else(|| self.raw.get("activeProfileId"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let mut stores: Vec<SecretStore> = candidates.iter().map(|d| SecretStore::load(d)).collect();
        if !cfg!(test)
            || std::env::var(crate::session::DATA_DIR_VAR)
                .ok()
                .map(|v| !v.trim().is_empty())
                .unwrap_or(false)
        {
            stores.push(SecretStore::load_shared());
        }
        // 1차: 활성 프로필 전용 키(`apiKey:<profile>`)를 우선 탐색한다.
        if let Some(ref prof) = active_profile {
            let scoped_key = profile_api_key_name(prof);
            for store in &stores {
                if let Some(k) = store
                    .get(&scoped_key)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                {
                    self.api_key = Some(k);
                    return;
                }
            }
        }
        // 2차: 기존 공용 키(`apiKey`)로 하위 호환 폴백한다.
        for store in &stores {
            if let Some(k) = store
                .api_key()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                self.api_key = Some(k);
                return;
            }
        }
    }
}



/// 프로필을 고르는 환경변수 (`help` 가 알리는 이름).
pub const PROFILE_ENV: &str = "CONNECT_CODE_PROFILE";

/// API 키 환경변수 이름 — 원본 `CredentialStore.EnvironmentVariable`.
pub const API_KEY_ENV: &str = "CONNECT_API_KEY";

/// API 키 저장 키 — 원본 `CredentialStore.Key`.
pub const SECRET_API_KEY: &str = "apiKey";

/// 프로필별 API 키 저장 키 이름(`apiKey:<profile>`). 프로필명이 비어 있으면 공용 키를 쓴다.
pub fn profile_api_key_name(profile: &str) -> String {
    let trimmed = profile.trim();
    if trimmed.is_empty() {
        SECRET_API_KEY.to_string()
    } else {
        format!("{SECRET_API_KEY}:{trimmed}")
    }
}

/// 시크릿 저장소 — 원본 `src/config/SecretStore.ts` 의 핵심.
///
/// 사용자 폴더의 `secrets.json`(`SecretStore::file_for`)에 API 키를 저장한다.
/// Windows 환경에서는 DPAPI 암호화(접두사 `dpapi:`)를 우선 지원하고, 기존 Base64 항목도 하위 호환으로 읽는다.
#[derive(Debug, Clone)]
pub struct SecretStore {
    secrets: std::collections::BTreeMap<String, String>,
}

impl SecretStore {
    /// 임의 파일 경로에서 시크릿 저장소를 읽는다(없으면 빈 저장소).
    ///
    /// DL-08(코드감사 2026-12-01): `Settings::load`와 달리 BOM 을 떼지 않았고, 파일이
    /// 있는데 읽기/파싱이 실패해도 조용히 빈 맵을 돌려줬다 — 이 상태로 프로필 키 하나만
    /// 저장하면 `save_at_file` 이 그 빈 맵 위에 한 키만 올려 기존에 저장된 다른 모든
    /// API 키를 덮어써 영구 삭제했다. 있는데 못 읽는 경우는 백업을 남기고 빈 맵으로
    /// "새로 만드는" 것과 구분되게 알린다(세션 스토어의 `read_store`와 같은 규칙).
    pub fn load_at_file(path: &std::path::Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return SecretStore { secrets: Default::default() };
        };
        let trimmed = raw.trim_start_matches('\u{feff}');
        if let Ok(secrets) = serde_json::from_str::<std::collections::BTreeMap<String, String>>(trimmed) {
            return SecretStore { secrets };
        }
        // 파일은 있는데 파싱이 안 된다 — 빈 맵으로 조용히 "새로 만들지" 않고 백업을 남긴다.
        if !raw.trim().is_empty() {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let bak = path.with_extension(format!("corrupt-{ts}.bak"));
            // Y-11: 키가 들어 있는 백업이므로 원본과 같은 비밀 파일 권한(Unix 0600)으로 쓴다. 같은 내용의 백업이 이미 있으면
            // (읽을 때마다 불리는 경로라) 새로 만들지 않는다.
            let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let already = path.parent().and_then(|d| std::fs::read_dir(d).ok()).is_some_and(|entries| {
                entries.flatten().any(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    name.starts_with(&format!("{stem}.corrupt-")) && std::fs::read_to_string(e.path()).is_ok_and(|c| c == raw)
                })
            });
            if !already {
                if let Err(e) = crate::storage::atomic_write_secret(&bak, raw.as_bytes()) {
                    eprintln!("[secrets] could not write the backup {}: {e}", bak.display());
                }
            }
            eprintln!(
                "[secrets] failed to parse secrets file {}; backed up to {} instead of overwriting it with an empty store",
                path.display(),
                bak.display()
            );
        }
        SecretStore { secrets: Default::default() }
    }

    /// 임의 파일 경로에 시크릿 저장소를 저장한다.
    pub fn save_at_file(&self, path: &std::path::Path) -> std::io::Result<()> {
        let raw = serde_json::to_string_pretty(&self.secrets)?;
        crate::storage::atomic_write_secret(path, raw.as_bytes())
    }

    /// 사용자 공유 폴더(`<Connect Code>/secrets.json`)의 시크릿 저장소를 읽는다.
    pub fn load_shared() -> Self {
        let p = crate::session::shared_secrets_path();
        if p.is_file() {
            return Self::load_at_file(&p);
        }
        Self::load(&crate::session::data_root())
    }

    /// 사용자 공유 폴더(`<Connect Code>/secrets.json`)에 시크릿 저장소를 기록한다.
    pub fn save_shared(&self) -> std::io::Result<()> {
        let target = crate::session::shared_secrets_path();
        if crate::session::is_cargo_test_process() && !crate::session::is_under_temp_dir(&target) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "refusing to write real shared secrets.json during tests",
            ));
        }
        self.save_at_file(&target)
    }

    /// 이 폴더의 시크릿 파일 경로 — plan/12: **항상 사용자 폴더 안**이다. 설정 폴더가 데이터 루트면 공용
    /// `<데이터 루트>/secrets.json`(`load_shared` 와 같은 파일), 그 밖의 폴더(작업 폴더 등)면
    /// `storage::root(폴더)/secrets.json`. 작업 폴더 안에는 만들지 않는다 — git 에 올라갈 수 있다.
    pub fn file_for(dir: &std::path::Path) -> std::path::PathBuf {
        Self::locate(dir, true)
    }

    /// 읽기 전용 경로 — `file_for` 와 같은 곳을 가리키되 예전 `.connect-code/` 를 사용자 폴더로 복사하지 않는다.
    /// 후보 폴더를 훑어 키를 찾는 읽기(B-01)가 남의 폴더에 부작용을 내지 않게 한다.
    fn file_for_read(dir: &std::path::Path) -> std::path::PathBuf {
        Self::locate(dir, false)
    }

    fn locate(dir: &std::path::Path, migrate: bool) -> std::path::PathBuf {
        let data_root = crate::session::data_root();
        let same = |a: &std::path::Path, b: &std::path::Path| {
            crate::session::normalized_workspace_path(&a.to_string_lossy())
                == crate::session::normalized_workspace_path(&b.to_string_lossy())
        };
        if same(dir, &data_root) {
            crate::session::shared_secrets_path()
        } else if migrate {
            crate::storage::path(dir, "secrets.json")
        } else {
            crate::session::workspace_dir(&dir.to_string_lossy()).join("secrets.json")
        }
    }

    /// 시크릿 파일을 읽는다(없으면 빈 저장소). 사용자 폴더에 없고 예전 위치(`<폴더>/.connect-code/secrets.json`)에만
    /// 있으면 그것을 읽는다 — 다음 저장에서 사용자 폴더로 옮겨 쓴다(원본은 지우지 않는다).
    pub fn load(workspace: &std::path::Path) -> Self {
        let path = Self::file_for_read(workspace);
        if !path.exists() {
            let legacy = workspace.join(".connect-code").join("secrets.json");
            if legacy.is_file() {
                return Self::load_at_file(&legacy);
            }
        }
        Self::load_at_file(&path)
    }

    pub fn new() -> Self {
        SecretStore { secrets: std::collections::BTreeMap::new() }
    }

    /// 저장된 값을 디코딩해 반환 (`dpapi:` 또는 레거시 base64 지원).
    pub fn get(&self, key: &str) -> Option<String> {
        self.secrets.get(key).and_then(|v| decode_secret_value(v))
    }

    /// API 키 조회 — `get(SECRET_API_KEY)`.
    pub fn api_key(&self) -> Option<String> {
        self.get(SECRET_API_KEY)
    }

    /// 프로필 전용 API 키 조회 — `apiKey:<profile>` 우선, 없으면 공용 `apiKey` 로 폴백.
    pub fn api_key_for_profile(&self, profile: Option<&str>) -> Option<String> {
        if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(k) = self
                .get(&profile_api_key_name(p))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                return Some(k);
            }
        }
        self.api_key()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    /// 특정 프로필에 저장된 전용 키가 있는지 여부.
    pub fn has_dedicated_profile_key(&self, profile: &str) -> bool {
        let p = profile.trim();
        if p.is_empty() {
            return false;
        }
        self.get(&profile_api_key_name(p))
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
    }

    /// 특정 프로필의 전용 API 키를 저장한다.
    pub fn set_profile_api_key(&mut self, profile: &str, value: &str) {
        let key = profile_api_key_name(profile);
        self.set(&key, value);
    }

    /// 키 삭제.
    pub fn remove(&mut self, key: &str) -> bool {
        self.secrets.remove(key).is_some()
    }

    /// `key` 에 값을 인코딩(Windows 에서는 DPAPI 암호화)해 기록한다.
    pub fn set(&mut self, key: &str, value: &str) {
        self.secrets.insert(key.to_string(), encode_secret_value(value));
    }

    /// 저장소 내 레거시 base64 항목이 있으면 현재 보호 방식(DPAPI 등)으로 업그레이드한다.
    pub fn upgrade_legacy_entries(&mut self) -> bool {
        let keys: Vec<String> = self.secrets.keys().cloned().collect();
        let mut changed = false;
        for k in keys {
            if let Some(raw) = self.secrets.get(&k).cloned() {
                if !raw.starts_with("dpapi:") {
                    if let Some(plain) = decode_secret_value(&raw) {
                        let next = encode_secret_value(&plain);
                        if next != raw {
                            self.secrets.insert(k, next);
                            changed = true;
                        }
                    }
                }
            }
        }
        changed
    }

    /// 시크릿 파일(`file_for`)에 저장한다.
    pub fn save(&self, workspace: &std::path::Path) -> std::io::Result<()> {
        let path = Self::file_for(workspace);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let raw = serde_json::to_string_pretty(&self.secrets)?;
        // M-6: 비밀 파일은 임시 파일 + 이름 바꾸기로 쓰고 Unix 에서는 0600 으로 만든다(다른 시크릿 저장과 같은 규칙).
        crate::storage::atomic_write_secret(&path, raw.as_bytes())
    }
}

/// 시크릿 값 보호 저장 (D-1): Windows 에서는 Win32 DPAPI (`CryptProtectData`) 로 현재 사용자 계정 전용 암호화하고,
/// 실패하거나 비-Windows 플랫폼이면 base64 로 폴백한다.
fn encode_secret_value(plain: &str) -> String {
    #[cfg(target_os = "windows")]
    {
        if let Some(enc) = dpapi_protect(plain.as_bytes()) {
            return format!("dpapi:{}", base64_encode_bytes(&enc));
        }
    }
    base64_encode(plain)
}

fn decode_secret_value(stored: &str) -> Option<String> {
    if let Some(b64) = stored.strip_prefix("dpapi:") {
        #[cfg(target_os = "windows")]
        {
            let cipher = base64_decode_bytes(b64)?;
            let plain = dpapi_unprotect(&cipher)?;
            return String::from_utf8(plain).ok();
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = b64;
            return None;
        }
    }
    base64_decode(stored)
}

#[cfg(target_os = "windows")]
mod win_dpapi {
    #[repr(C)]
    pub struct DataBlob {
        pub cb_data: u32,
        pub pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    extern "system" {
        pub fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut core::ffi::c_void,
            p_prompt_struct: *const core::ffi::c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
        pub fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut core::ffi::c_void,
            p_prompt_struct: *const core::ffi::c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn LocalFree(h_mem: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    }

    pub const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
}

#[cfg(target_os = "windows")]
fn dpapi_protect(plain: &[u8]) -> Option<Vec<u8>> {
    use win_dpapi::*;
    let mut input_buf = plain.to_vec();
    let blob_in = DataBlob {
        cb_data: input_buf.len() as u32,
        pb_data: input_buf.as_mut_ptr(),
    };
    let mut blob_out = DataBlob {
        cb_data: 0,
        pb_data: core::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &blob_in,
            core::ptr::null(),
            core::ptr::null(),
            core::ptr::null_mut(),
            core::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut blob_out,
        )
    };
    if ok == 0 || blob_out.pb_data.is_null() {
        return None;
    }
    let slice = unsafe { core::slice::from_raw_parts(blob_out.pb_data, blob_out.cb_data as usize) };
    let out = slice.to_vec();
    unsafe {
        LocalFree(blob_out.pb_data as *mut core::ffi::c_void);
    }
    Some(out)
}

#[cfg(target_os = "windows")]
fn dpapi_unprotect(cipher: &[u8]) -> Option<Vec<u8>> {
    use win_dpapi::*;
    let mut input_buf = cipher.to_vec();
    let blob_in = DataBlob {
        cb_data: input_buf.len() as u32,
        pb_data: input_buf.as_mut_ptr(),
    };
    let mut blob_out = DataBlob {
        cb_data: 0,
        pb_data: core::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &blob_in,
            core::ptr::null_mut(),
            core::ptr::null(),
            core::ptr::null_mut(),
            core::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut blob_out,
        )
    };
    if ok == 0 || blob_out.pb_data.is_null() {
        return None;
    }
    let slice = unsafe { core::slice::from_raw_parts(blob_out.pb_data, blob_out.cb_data as usize) };
    let out = slice.to_vec();
    unsafe {
        LocalFree(blob_out.pb_data as *mut core::ffi::c_void);
    }
    Some(out)
}

// ---------------------------------------------------------------- base64

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// base64 바이트 인코딩 — 의존성 없는 최소 구현.
fn base64_encode_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(B64_ALPHABET[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPHABET[(n >> 6) as usize & 63] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ALPHABET[n as usize & 63] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// base64 문자열 인코딩.
fn base64_encode(input: &str) -> String {
    base64_encode_bytes(input.as_bytes())
}

/// base64 바이트 디코딩 — `=` 패딩 허용, 잘못된 문자면 `None`.
fn base64_decode_bytes(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf: u32 = 0;
    let mut bits = 0u32;
    for c in input.chars() {
        if c == '=' {
            continue;
        }
        let v = B64_ALPHABET.iter().position(|&b| b as char == c)? as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

/// base64 문자열 디코딩 — `=` 패딩 허용, 잘못된 문자면 `None`.
fn base64_decode(input: &str) -> Option<String> {
    base64_decode_bytes(input).map(|out| String::from_utf8_lossy(&out).into_owned())
}

/// `--config` 경로가 파일인가.
pub fn config_exists(path: &Option<std::path::PathBuf>) -> bool {
    path.as_ref().map(|p| p.is_file()).unwrap_or(false)
}

/// 설정 이관 — 원본 `SettingsPortability` 핵심.
/// 설정을 내보내기(export)하고 가져오기(import)한다.
/// `apiKey` 는 내보내기 시 제외한다(비밀 — `SecretStore` 가 담당).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PortableSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "baseUrl")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "permissionMode")]
    pub permission_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "outputLanguage")]
    pub output_language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "maxIterations")]
    pub max_iterations: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "maxTokens")]
    pub max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "maxContextFiles")]
    pub max_context_files: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stub_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "topP")]
    pub top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "topK")]
    pub top_k: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "reasoningEffort")]
    pub reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub think: Option<String>,
}

impl PortableSettings {
    /// `Settings` 에서 내보내기 — `apiKey` 제외.
    pub fn from_settings(s: &Settings) -> Self {
        PortableSettings {
            engine: Some(s.engine.as_str().to_string()),
            base_url: Some(s.base_url.clone()),
            model: if s.model.is_empty() { None } else { Some(s.model.clone()) },
            permission_mode: Some(s.permission_mode.as_str().to_string()),
            mode: Some(s.mode.as_str().to_string()),
            output_language: Some(s.output_language.as_str().to_string()),
            max_iterations: Some(s.max_iterations),
            temperature: Some(s.temperature),
            max_tokens: Some(s.max_tokens),
            max_context_files: Some(s.max_context_files),
            stub_mode: if s.stub_mode.is_empty() { None } else { Some(s.stub_mode.clone()) },
            top_p: s.top_p,
            top_k: s.top_k,
            reasoning_effort: s.reasoning_effort.clone(),
            think: if s.think.is_empty() { None } else { Some(s.think.clone()) },
        }
    }

    /// 내보내기 JSON.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }

    /// 가져오기 — JSON → `Settings` 에 적용(`apiKey` 는 안 됨).
    pub fn apply_to(&self, s: &mut Settings) {
        if let Some(v) = &self.engine {
            if let Ok(e) = v.parse::<EngineId>() {
                s.engine = e;
            }
        }
        if let Some(v) = &self.base_url {
            s.base_url = v.clone();
        }
        if let Some(v) = &self.model {
            s.model = v.clone();
        }
        if let Some(v) = &self.permission_mode {
            if let Ok(p) = v.parse::<PermissionMode>() {
                s.permission_mode = p;
            }
        }
        if let Some(v) = &self.mode {
            if let Ok(m) = v.parse::<RunMode>() {
                s.mode = m;
            }
        }
        if let Some(v) = &self.output_language {
            if let Ok(l) = v.parse::<Language>() {
                s.output_language = l;
            }
        }
        if let Some(v) = self.max_iterations {
            s.max_iterations = v;
        }
        if let Some(v) = self.temperature {
            s.temperature = v;
        }
        if let Some(v) = self.max_tokens {
            s.max_tokens = v;
        }
        if let Some(v) = self.max_context_files {
            s.max_context_files = v;
        }
        if let Some(v) = self.top_p {
            s.top_p = Some(v);
        }
        if let Some(v) = self.top_k {
            s.top_k = Some(v);
        }
        if let Some(v) = &self.reasoning_effort {
            s.reasoning_effort = Some(v.clone());
        }
        if let Some(v) = &self.think {
            s.think = v.clone();
        }
        if let Some(v) = &self.stub_mode {
            s.stub_mode = v.clone();
        }
    }

    /// 파일로 내보내기.
    pub fn export(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self)?)
    }

    /// 파일에서 가져오기.
    pub fn import(path: &std::path::Path) -> std::io::Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        Ok(serde_json::from_str(&raw)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 48차 BUG-003: 손으로 고친 설정(`"AUTO"`, `" run "`)을 거부하지 않고, 틀린 값이면 허용값을 알려 준다.
    #[test]
    fn run_and_permission_modes_parse_leniently_and_list_the_allowed_values() {
        assert_eq!("AUTO".parse::<RunMode>(), Ok(RunMode::Auto));
        assert_eq!(" Run ".parse::<RunMode>(), Ok(RunMode::Run));
        assert_eq!("Multi-Edit".parse::<RunMode>(), Ok(RunMode::MultiEdit));
        assert_eq!("READONLY".parse::<PermissionMode>(), Ok(PermissionMode::ReadOnly));
        assert_eq!("workspacewrite".parse::<PermissionMode>(), Ok(PermissionMode::WorkspaceWrite));
        let e = "turbo".parse::<RunMode>().unwrap_err();
        assert!(e.contains("turbo") && e.contains("multi-edit") && e.contains("auto"), "{e}");
        let e = "foo".parse::<PermissionMode>().unwrap_err();
        assert!(e.contains("foo") && e.contains("workspaceWrite"), "{e}");
    }

    /// B-01: 다른 폴더의 시크릿을 읽는 것만으로 그 폴더의 예전 `.connect-code/` 가 사용자 폴더로 복사되면 안 된다.
    #[test]
    fn reading_secrets_of_another_folder_does_not_copy_its_legacy_state() {
        let root = std::env::temp_dir().join(format!("connect-b01-{}", uuid::Uuid::new_v4()));
        let foreign = root.join("foreign");
        std::fs::create_dir_all(foreign.join(".connect-code")).unwrap();
        std::fs::write(foreign.join(".connect-code").join("hooks.json"), "{}").unwrap();
        let _guard = crate::session::TestRootGuard::set(&root.join("data"));
        let _ = SecretStore::load(&foreign);
        let mut s = Settings::default();
        s.resolve_secret_api_key_with(&None, &Some(foreign.clone()), false);
        let state = crate::session::workspace_dir(&foreign.to_string_lossy());
        assert!(!state.join("hooks.json").exists(), "legacy state must not be migrated by a read: {}", state.display());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// U-1: `--server` 는 `--base-url` 의 별칭 — 값이 적용되고, 둘 다 주면 `--base-url` 이 이긴다.
    #[test]
    fn server_flag_is_an_alias_of_base_url() {
        let parse = |extra: &[&str]| {
            let mut argv: Vec<String> = ["connect-code-cli", "run", "hi"].iter().map(|s| s.to_string()).collect();
            argv.extend(extra.iter().map(|s| s.to_string()));
            crate::args::CliArgs::parse(&argv).unwrap()
        };
        let mut s = Settings::default();
        s.apply_cli(&parse(&["--server", "http://127.0.0.1:9/v1"]));
        assert_eq!(s.base_url, "http://127.0.0.1:9/v1");
        let mut s = Settings::default();
        s.apply_cli(&parse(&["--server", "http://127.0.0.1:9/v1", "--base-url", "http://127.0.0.1:7/v1"]));
        assert_eq!(s.base_url, "http://127.0.0.1:7/v1");
    }

    /// M-4: config.json 이 명시한 값은 환경변수(.env 포함)보다 앞서고, 파일에 없는 키는 환경변수가 채운다.
    #[test]
    fn config_file_values_win_over_env_but_env_fills_gaps() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-m4-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("tmpdir");
        let path = dir.join("config.json");
        std::fs::write(&path, r#"{ "mode": "plan", "maxIterations": 4 }"#).expect("write");
        std::env::set_var("CONNECT_MODE", "auto");
        std::env::set_var("CONNECT_MAX_ITERATIONS", "99");
        std::env::set_var("CONNECT_TEMPERATURE", "0.77");
        let s = Settings::load_silent(&Some(path.clone()));
        std::env::remove_var("CONNECT_MODE");
        std::env::remove_var("CONNECT_MAX_ITERATIONS");
        std::env::remove_var("CONNECT_TEMPERATURE");
        let _ = std::fs::remove_dir_all(&dir);
        let s = s.expect("load");
        assert_eq!(s.mode.as_str(), "plan", "파일의 mode 가 환경변수보다 앞서야 한다");
        assert_eq!(s.max_iterations, 4);
        assert!((s.temperature - 0.77).abs() < 1e-9, "파일에 없는 키는 환경변수가 채운다");
    }

    /// config.json 의 baseUrl 이 기본 주소와 똑같으면 `.env`·환경변수가 이기고, 다르면 파일이 이긴다
    /// (앱이 기본 주소를 파일에 스스로 적기 때문 — 아니면 `.env` 에 적은 주소가 늘 무시된다).
    #[test]
    fn t3_env_base_url_wins_only_over_the_default_written_by_the_app() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-t3-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("tmpdir");
        let path = dir.join("config.json");
        assert!(Settings::ensure_installed(&path), "the app writes the default address itself");
        std::env::set_var("CONNECT_BASE_URL", "http://127.0.0.1:9/v1");
        let installed = Settings::load_silent(&Some(path.clone()));
        std::fs::write(&path, r#"{ "baseUrl": "http://127.0.0.1:7/v1" }"#).expect("write");
        let chosen = Settings::load_silent(&Some(path.clone()));
        std::env::remove_var("CONNECT_BASE_URL");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(installed.expect("load").base_url, "http://127.0.0.1:9/v1");
        assert_eq!(chosen.expect("load").base_url, "http://127.0.0.1:7/v1");
    }

    /// U-3: 스네이크 케이스 최상위 키(`base_url` 등)도 카멜 케이스와 같이 읽힌다.
    #[test]
    fn snake_case_top_level_keys_are_read() {
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-u3-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("tmpdir");
        let path = dir.join("config.json");
        std::fs::write(&path, r#"{ "base_url": "http://127.0.0.1:9/v1", "max_iterations": 5 }"#).expect("write");
        let s = Settings::load_silent(&Some(path.clone()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = s.expect("load");
        assert_eq!(s.base_url, "http://127.0.0.1:9/v1");
        assert_eq!(s.max_iterations, 5);
    }

    /// U-5: `--max-iterations 12.0` 같은 실수 표기도 소비된다(파서가 허용하는 값이 조용히 버려지지 않는다).
    #[test]
    fn float_integer_cli_values_are_consumed() {
        assert_eq!(parse_whole_number("1500.0"), Some(1500));
        assert_eq!(parse_whole_number(" 7 "), Some(7));
        assert_eq!(parse_whole_number("-1"), None);
        assert_eq!(parse_whole_number("abc"), None);
        let argv: Vec<String> = ["connect-code-cli", "run", "hi", "--max-iterations", "12.0"].iter().map(|s| s.to_string()).collect();
        let a = crate::args::CliArgs::parse(&argv).unwrap();
        let mut s = Settings::default();
        s.apply_cli(&a);
        assert_eq!(s.max_iterations, 12);
    }

    #[test]
    fn base64_roundtrip() {
        for s in ["", "a", "ab", "abc", "hello world", "sk-abc123.한국어"] {
            let enc = base64_encode(s);
            assert_eq!(base64_decode(&enc).as_deref(), Some(s));
        }
    }

    #[test]
    fn base64_decode_rejects_bad_char() {
        assert_eq!(base64_decode("abc!"), None);
    }

    #[test]
    fn nested_generation_keys_win_over_legacy_top_level_keys() {
        let dir = std::env::temp_dir().join(format!("connect-nested-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("tmpdir");
        let path = dir.join("config.json");
        std::fs::write(
            &path,
            r#"{ "temperature": 0.2, "topP": 0.1, "topK": 5, "maxTokens": 100, "maxIterations": 3,
                 "generation": { "temperature": 0.9, "topP": 0.8, "topK": 40, "maxOutputTokens": 200 },
                 "runtime": { "maxIterations": 7 } }"#,
        )
        .expect("write");
        let s = Settings::load(&Some(path)).expect("load");
        assert!((s.temperature - 0.9).abs() < 1e-9);
        assert_eq!(s.top_p, Some(0.8));
        assert_eq!(s.top_k, Some(40));
        assert_eq!(s.max_tokens, 200);
        assert_eq!(s.max_iterations, 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 18차 QA(2026-12-04, E-02): `interactiveControlTimeoutMs` 는 `KNOWN_TOP_KEYS` 화이트리스트에
    /// 있어 "알 수 없는 키" 경고는 피했지만, 이 값을 `Settings.interactive_control_timeout_ms` 로
    /// 옮기는 코드가 전혀 없었다(CLI 플래그 `--interactive-control-timeout` 만 작동) — 설정
    /// 파일로는 원천적으로 바꿀 수 없었다. 이제 실제로 반영된다.
    #[test]
    fn interactive_control_timeout_ms_is_actually_read_from_the_config_file() {
        let dir = std::env::temp_dir().join(format!("connect-ictm-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("tmpdir");
        let path = dir.join("config.json");
        std::fs::write(&path, r#"{ "interactiveControlTimeoutMs": 3000 }"#).expect("write");
        let s = Settings::load(&Some(path)).expect("load");
        assert_eq!(s.interactive_control_timeout_ms, 3000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn secret_store_set_get() {
        let mut s = SecretStore::new();
        s.set(SECRET_API_KEY, "sk-test-123");
        assert_eq!(s.api_key().as_deref(), Some("sk-test-123"));
        // 저장된 값은 base64(평문 아님).
        assert_ne!(s.secrets.get(SECRET_API_KEY).unwrap(), "sk-test-123");
    }

    #[test]
    fn secret_store_save_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("connect-secret-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let mut s = SecretStore::new();
        s.set(SECRET_API_KEY, "sk-persist");
        s.save(&dir).unwrap();
        let s2 = SecretStore::load(&dir);
        assert_eq!(s2.api_key().as_deref(), Some("sk-persist"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn secret_store_empty_when_absent() {
        let dir = std::env::temp_dir().join(format!("connect-secret-none-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let s = SecretStore::load(&dir);
        assert_eq!(s.api_key(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dl08_secret_store_strips_bom_and_backs_up_instead_of_silently_wiping_on_parse_failure() {
        // DL-08(코드감사 2026-12-01): BOM 이 있으면 파싱이 깨져 빈 맵으로 읍 — 그 상태에서
        // 다른 키 하나만 `set`+`save`하면 기존 키가 전부 영구 삭제됐다.
        let dir = std::env::temp_dir().join(format!("connect-secret-bom-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let secrets_path = SecretStore::file_for(&dir);
        std::fs::create_dir_all(secrets_path.parent().unwrap()).unwrap();
        let bom_json = format!(
            "\u{feff}{}",
            serde_json::json!({ SECRET_API_KEY: encode_secret_value("sk-bom-value") })
        );
        std::fs::write(&secrets_path, bom_json).unwrap();
        let s = SecretStore::load(&dir);
        assert_eq!(s.api_key().as_deref(), Some("sk-bom-value"), "BOM 이 있어도 읽혀야 한다");

        // 손상된(파싱 불가) 파일은 빈 맵으로 조용히 "새로 만들지" 않고 백업을 남긴다.
        std::fs::write(&secrets_path, "{not valid json").unwrap();
        let s2 = SecretStore::load(&dir);
        assert_eq!(s2.api_key(), None);
        let backups: Vec<_> = std::fs::read_dir(secrets_path.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("corrupt"))
            .collect();
        assert!(!backups.is_empty(), "손상된 파일은 지우지 말고 백업을 남겨야 한다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn portable_settings_excludes_api_key() {
        let mut s = Settings::default();
        s.api_key = Some("sk-secret-123".into());
        s.model = "my-model".into();
        let p = PortableSettings::from_settings(&s);
        let j = p.to_json();
        // apiKey 는 JSON 에 안 됨.
        assert!(j.get("apiKey").is_none());
        assert_eq!(j["model"], "my-model");
        assert_eq!(j["engine"], "openai-compat");
    }

    #[test]
    fn portable_settings_roundtrip() {
        let mut s = Settings::default();
        s.model = "model-a".into();
        s.max_iterations = 50;
        s.temperature = 0.3;
        let p = PortableSettings::from_settings(&s);
        // 다른 설정에 적용.
        let mut s2 = Settings::default();
        p.apply_to(&mut s2);
        assert_eq!(s2.model, "model-a");
        assert_eq!(s2.max_iterations, 50);
        assert!((s2.temperature - 0.3).abs() < 1e-9);
        // apiKey 는 이관 안 됨.
        assert_eq!(s2.api_key, None);
    }

    #[test]
    fn dotted_keys_load_as_nested() {
        // help 가 광고하는 경로: "settings file: VS Code settings.json, dotted keys, or nested JSON".
        // VS Code settings.json 스타일 — 접두사 + 점 표기 평면 키.
        let dir = std::env::temp_dir().join(format!("connect-dotted-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("tmpdir");
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r#"{ "connectCode.maxIterations": 30, "connectCode.temperature": 0.3 }"#,
        )
        .expect("write");
        let s = Settings::load(&Some(path)).expect("점 표기 키는 읽혀야 한다");
        assert_eq!(s.max_iterations, 30, "점 표기 키가 기본값으로 조용히 넘어갔다");
        assert!((s.temperature - 0.3).abs() < 1e-9);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// plan/41 Q-07: 점 표기 `connectCode.*` 키와 나란히 있는 최상위 설정(`model`·`baseUrl` 등)이 지워지면 안 된다.
    #[test]
    fn connect_code_prefix_keeps_sibling_top_level_settings() {
        let dir = std::env::temp_dir().join(format!("connect-sibling-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("tmpdir");
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r#"{ "connectCode.maxIterations": 30, "model": "model-keep", "baseUrl": "http://127.0.0.1:9/v1" }"#,
        )
        .expect("write");
        let s = Settings::load(&Some(path)).expect("읽혀야 한다");
        assert_eq!(s.max_iterations, 30);
        assert_eq!(s.model, "model-keep", "형제 최상위 설정이 조용히 사라졌다");
        assert_eq!(s.base_url, "http://127.0.0.1:9/v1");
        let _ = std::fs::remove_dir_all(&dir);

        // 래퍼만 있는 파일은 예전처럼 안쪽이 전체다.
        let mut only = serde_json::json!({ "connectCode": { "model": "inner" } });
        unwrap_connect_code(&mut only);
        assert_eq!(only["model"], "inner");
        // 같은 키는 최상위(형제)가 이긴다.
        let mut both = serde_json::json!({ "connectCode": { "model": "inner", "temperature": 0.2 }, "model": "outer" });
        unwrap_connect_code(&mut both);
        assert_eq!(both["model"], "outer");
        assert_eq!(both["temperature"], 0.2);
    }

    #[test]
    fn load_errors_name_the_file_and_reason() {
        // 수용 기준: 설정 로딩 실패 시 명확한 오류 메시지 — 파일 경로와 이유를 함께 담는다
        // (원본 sessions export 의 "사람의 말 + 진단" 규약과 같은 자리).
        let dir = std::env::temp_dir().join(format!("connect-cfgerr-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("tmpdir");
        let path = dir.join("broken.json");
        std::fs::write(&path, "{ not json").expect("write");
        let err = Settings::load(&Some(path.clone())).unwrap_err().to_string();
        assert!(err.contains(&path.display().to_string()), "경로가 없다: {err}");
        assert!(!err.trim().is_empty(), "메시지가 비어 있다");
        // 키 타입이 어긋난 경우 (스키마는 타입을 본다) 도 같은 자르명한 파일명을 넣는다.
        std::fs::write(&path, r#"{ "maxIterations": "many" }"#).expect("write");
        let err2 = Settings::load(&Some(path)).unwrap_err().to_string();
        assert!(err2.contains("broken.json"), "경로가 없다: {err2}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// F-5: 타입이 틀리거나 범위 밖인 수치는 말해 주고, 정상 값은 조용하다.
    #[test]
    fn bad_setting_values_reports_wrong_type_and_range_only() {
        let bad = serde_json::json!({
            "runtime": { "maxIterations": "abc" },
            "generation": { "temperature": 99 },
            "requestTimeout": -5,
            "maxTokens": 1.5
        });
        let w = bad_setting_values(&bad).join("\n");
        assert!(w.contains("runtime.maxIterations") && w.contains("generation.temperature"), "{w}");
        assert!(w.contains("requestTimeout") && w.contains("maxTokens"), "{w}");
        let ok = serde_json::json!({ "runtime": { "maxIterations": 30 }, "temperature": 0.31, "maxTokens": 777 });
        assert!(bad_setting_values(&ok).is_empty());
    }

    #[test]
    fn portable_settings_export_import() {
        let dir = std::env::temp_dir().join(format!("connect-portable-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("export.json");
        let mut s = Settings::default();
        s.model = "model-b".into();
        let p = PortableSettings::from_settings(&s);
        p.export(&path).unwrap();
        let p2 = PortableSettings::import(&path).unwrap();
        assert_eq!(p2.model.as_deref(), Some("model-b"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_installed_creates_then_skips() {
        let dir = std::env::temp_dir().join(format!("connect-install-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("settings.json");
        // 없음 — 생성(true).
        assert!(Settings::ensure_installed(&path));
        assert!(path.is_file());
        let raw = std::fs::read_to_string(&path).unwrap();
        let j: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(j["engine"], "openai-compat");
        assert!(j.get("apiKey").is_none());
        // 이미 있음 — 덮어쓰지 않음(false).
        assert!(!Settings::ensure_installed(&path));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_flag_selects_that_server_and_refuses_an_unknown_name() {
        let dir = std::env::temp_dir().join(format!("connect-profile-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(
            &path,
            r#"{"activeProfile":"a","profiles":[
                {"id":"a","name":"a","baseUrl":"http://127.0.0.1:1/v1","model":"ma"},
                {"id":"b","name":"b","label":"Second","baseUrl":"http://127.0.0.1:2/v1","model":"mb"}]}"#,
        )
        .unwrap();
        let load = |extra: &[&str]| {
            let mut argv = vec!["run".to_string(), "hi".to_string()];
            argv.extend(extra.iter().map(|s| s.to_string()));
            let args = crate::args::CliArgs::parse(&argv).unwrap();
            let mut s = Settings::load(&Some(path.clone())).unwrap();
            s.select_profile(&args).map(|()| {
                s.apply_cli(&args);
                s
            })
        };
        assert_eq!(load(&[]).unwrap().model, "ma");
        for name in ["b", "Second"] {
            let s = load(&["--profile", name]).unwrap();
            assert_eq!((s.model.as_str(), s.base_url.as_str()), ("mb", "http://127.0.0.1:2/v1"), "{name}");
            assert_eq!(s.raw_str("activeProfile"), Some("b"));
        }
        assert_eq!(load(&["--profile", "b", "--model", "x"]).unwrap().model, "x");
        let error = load(&["--profile", "nope"]).err().expect("unknown profile").to_string();
        assert!(error.contains("nope") && error.contains("a, b"), "{error}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn flag_beats_file_beats_default_on_the_real_path() {
        // 문서 예제 (plan/정리.md §2 — "우선순위 플래그>파일>env>기본").
        // 실행 경로 그대로 탄다: Settings::load(파일) → apply_cli(플래그) — agent.rs run_command.
        // env 레이어는 프로세스 전역이라 경쟁한다 — env 매핑이 없는 키(outputLanguage) 로 잡는다.
        let dir = std::env::temp_dir().join(format!("connect-ladder-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("tmpdir");
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{ "outputLanguage": "en" }"#).expect("write");

        // 파일 > 기본
        let s = Settings::load(&Some(path.clone())).expect("파일 값이 읽혀야 한다");
        assert_eq!(
            s.output_language, Language::En,
            "설정 파일 값이 기본값(Auto)으로 조용히 넘어갔다"
        );

        // 플래그 > 파일
        let args = crate::args::CliArgs::parse(&[
            "run".to_string(),
            "--output-language".to_string(),
            "ko".to_string(),
        ])
        .expect("플래그는 파싱돼야 한다");
        let mut s = Settings::load(&Some(path)).expect("load");
        s.apply_cli(&args);
        assert_eq!(
            s.output_language, Language::Ko,
            "플래그(--output-language ko)가 파일 값(en)을 이기지 못했다"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vscode_full_settings_export_loads_all_sections_and_mcp() {
        // 파일의 baseUrl 이 기본 주소라 다른 시험이 넣은 CONNECT_BASE_URL 이 이긴다 — 겹치지 않게 잠근다.
        let _g = crate::session::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("connect-vsc-export-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("connect-code-settings.json");
        let export = serde_json::json!({
            "type": "connect-code-settings",
            "version": "1.7.2",
            "settings": {
                "mode": "auto",
                "language": "ko",
                "outputLanguage": "ko",
                "requestTimeout": 900,
                "maxContextFiles": 256,
                "profiles": [
                    {
                        "id": "default-openai-compatible",
                        "label": "OpenAI-compatible",
                        "engine": "openai-compat",
                        "baseUrl": "http://127.0.0.1:8000/v1",
                        "model": "qwen_3.8"
                    }
                ],
                "activeProfileId": "default-openai-compatible",
                "generation.temperature": 0.65,
                "generation.topK": 20,
                "generation.maxOutputTokens": 65536,
                "runtime.maxIterations": 999,
                "contextWindow.maxTokens": 300000,
                "outputVisibility.hideNonEssentialTasks": true,
                "integrations.mcp.enabled": true,
                "integrations.mcp.defaultRequestTimeoutMs": 150000,
                "integrations.mcp.servers": [
                    {
                        "id": "playwright",
                        "label": "Playwright",
                        "transport": "stdio",
                        "command": "npx",
                        "args": ["-y", "@playwright/mcp@latest"],
                        "enabled": true,
                        "requestTimeoutMs": 30000
                    }
                ],
                "secondBrain.enabled": true,
                "secondBrain.path": "d:\\Obsidian\\Vault",
                "skills.paths": ["d:\\skills\\a"]
            }
        });
        std::fs::write(&path, export.to_string()).unwrap();

        let s = Settings::load(&Some(path)).unwrap();
        assert_eq!(s.mode, RunMode::Auto);
        assert_eq!(s.language, Language::Ko);
        assert_eq!(s.output_language, Language::Ko);
        assert_eq!(s.request_timeout_ms, 900_000);
        assert_eq!(s.max_context_files, 256);
        assert_eq!(s.model, "qwen_3.8");
        assert_eq!(s.base_url, "http://127.0.0.1:8000/v1");
        assert!((s.temperature - 0.65).abs() < 1e-6);
        assert_eq!(s.top_k, Some(20));
        assert_eq!(s.max_tokens, 65536);
        assert_eq!(s.max_iterations, 999);
        assert_eq!(s.raw_u64("contextWindow.maxTokens", 0), 300_000);
        assert!(s.raw_bool("outputVisibility.hideNonEssentialTasks", false));
        assert_eq!(s.raw_str("secondBrain.path"), Some("d:\\Obsidian\\Vault"));

        // McpManager 가 `id` 필드 기반 VS Code MCP 서버를 정상 파싱해야 한다.
        let mgr = crate::mcp::McpManager::from_settings(&s.raw);
        assert_eq!(mgr.configs().len(), 1);
        assert_eq!(mgr.configs()[0].name, "playwright");
        assert_eq!(mgr.configs()[0].request_timeout_ms, Some(30_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn secret_store_api_key_is_loaded_automatically_when_config_api_key_is_empty() {
        let dir = std::env::temp_dir().join(format!("connect-sec-load-{}", uuid::Uuid::new_v4()));
        let ws = dir.join("workspace");
        std::fs::create_dir_all(&ws).unwrap();

        // 작업공간 `.connect-code/secrets.json` 에 base64 로 API 키를 저장.
        let mut store = SecretStore::load(&ws);
        store.set(SECRET_API_KEY, "sk-test-secret-from-workspace");
        store.save(&ws).unwrap();

        // 설정 파일에는 `"apiKey": ""` (빈 문자열)과 `"workspace"` 경로만 있음 (데스크톱 저장 형식).
        let cfg_path = dir.join("config.json");
        let cfg_json = serde_json::json!({
            "engine": "openai-compat",
            "baseUrl": "http://127.0.0.1:8000/v1",
            "model": "",
            "apiKey": "",
            "workspace": ws.to_string_lossy(),
        });
        std::fs::write(&cfg_path, cfg_json.to_string()).unwrap();

        // 1) Settings::load 만으로도 `"workspace"` 의 SecretStore 에서 키를 자동으로 읽어와야 한다.
        let s1 = Settings::load(&Some(cfg_path.clone())).unwrap();
        assert_eq!(s1.api_key.as_deref(), Some("sk-test-secret-from-workspace"));

        // 2) config.json 에 `"workspace"` 가 없더라도 `--cwd` 가 주어지면 apply_cli 에서 SecretStore 키를 읽어야 한다.
        let cfg2_path = dir.join("config2.json");
        std::fs::write(&cfg2_path, r#"{"apiKey": ""}"#).unwrap();
        let mut s2 = Settings::load(&Some(cfg2_path.clone())).unwrap();
        let args = crate::args::CliArgs::parse(&[
            "models".to_string(),
            "--config".to_string(),
            cfg2_path.to_string_lossy().into_owned(),
            "--cwd".to_string(),
            ws.to_string_lossy().into_owned(),
        ])
        .unwrap();
        s2.apply_cli(&args);
        assert_eq!(s2.api_key.as_deref(), Some("sk-test-secret-from-workspace"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_scoped_secret_store_api_keys_isolate_profiles_and_fallback() {
        let dir = std::env::temp_dir().join(format!("connect-prof-sec-{}", uuid::Uuid::new_v4()));
        let ws = dir.join("workspace");
        std::fs::create_dir_all(&ws).unwrap();

        let mut store = SecretStore::load(&ws);
        store.set(SECRET_API_KEY, "sk-shared-fallback");
        store.set_profile_api_key("prof-a", "sk-only-for-a");
        store.set_profile_api_key("prof-b", "sk-only-for-b");
        store.save(&ws).unwrap();

        let reloaded = SecretStore::load(&ws);
        assert_eq!(reloaded.api_key_for_profile(Some("prof-a")).as_deref(), Some("sk-only-for-a"));
        assert_eq!(reloaded.api_key_for_profile(Some("prof-b")).as_deref(), Some("sk-only-for-b"));
        assert_eq!(reloaded.api_key_for_profile(Some("prof-c")).as_deref(), Some("sk-shared-fallback"));
        assert!(reloaded.has_dedicated_profile_key("prof-a"));
        assert!(!reloaded.has_dedicated_profile_key("prof-c"));

        // Settings::load 가 activeProfile 에 맞는 전용 키를 우선 선택하는지 확인.
        let cfg_path = dir.join("config.json");
        let cfg = serde_json::json!({
            "activeProfile": "prof-b",
            "workspace": ws.to_string_lossy(),
            "apiKey": "",
            "profiles": {
                "prof-a": { "engine": "openai-compat", "baseUrl": "http://127.0.0.1:8001/v1", "model": "m-a" },
                "prof-b": { "engine": "openai-compat", "baseUrl": "http://127.0.0.1:8002/v1", "model": "m-b" }
            }
        });
        std::fs::write(&cfg_path, cfg.to_string()).unwrap();
        let loaded = Settings::load(&Some(cfg_path)).unwrap();
        assert_eq!(loaded.api_key.as_deref(), Some("sk-only-for-b"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn secret_store_dpapi_roundtrip_and_legacy_base64_migration() {
        let dir = std::env::temp_dir().join(format!("connect-dpapi-{}", uuid::Uuid::new_v4()));
        let path = SecretStore::file_for(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();

        // 레거시 순수 base64 파일을 먼저 작성.
        let legacy = serde_json::json!({
            "apiKey": base64_encode("sk-legacy-b64-value")
        });
        std::fs::write(&path, legacy.to_string()).unwrap();

        // 로드시 레거시 base64 를 정상 복호화해야 한다.
        let mut store = SecretStore::load(&dir);
        assert_eq!(store.api_key().as_deref(), Some("sk-legacy-b64-value"));

        // upgrade_legacy_entries 후 Windows 에서는 dpapi: 접두사로 암호화되어 저장된다.
        let upgraded = store.upgrade_legacy_entries();
        store.save(&dir).unwrap();
        #[cfg(target_os = "windows")]
        {
            assert!(upgraded, "Windows DPAPI 마이그레이션이 수행되어야 한다");
            let raw = std::fs::read_to_string(&path).unwrap();
            assert!(raw.contains("dpapi:"), "저장된 비밀값에 dpapi: 접두사가 있어야 한다");
            assert!(!raw.contains("sk-legacy-b64-value"), "평문이 노출되면 안 된다");
        }
        #[cfg(not(target_os = "windows"))]
        let _ = upgraded;

        // 재로딩 후에도 원문이 복원되어야 한다.
        let store2 = SecretStore::load(&dir);
        assert_eq!(store2.api_key().as_deref(), Some("sk-legacy-b64-value"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unified_aliased_settings_and_mcp_formats_work_identically() {
        let dir = std::env::temp_dir().join(format!("connect-unified-cfg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("settings.json");
        let raw = serde_json::json!({
            "type": "connect-code-settings",
            "version": "1.7.12",
            "settings": {
                "activeProfileId": "p1",
                "profiles": [
                    { "id": "p1", "label": "Primary", "engine": "openai-compat", "baseUrl": "http://127.0.0.1:8123/v1", "model": "qwen" }
                ],
                "secondBrain.retrieval.mode": "vector",
                "secondBrain.compile.extractEntities": true,
                "hooks.contextInjection.injectReadme": true,
                "runtime.maxShellCallsPerRun": 42,
                "smartRouting.enabled": true,
                "smartRouting.lightModel": "mini-1",
                "completionVerification.commands": ["cargo check"],
                "contextWindow.compaction.targetRatio": 0.25,
                "plugins.enabled": true,
                "plugins.paths": ["my-plugins"],
                "mcpServers": {
                    "claude-style": {
                        "type": "sse",
                        "url": "http://localhost:8080/mcp",
                        "env": { "API_KEY": "dummy" },
                        "headers": { "X-Test": "1" },
                        "disabled": true
                    }
                }
            }
        });
        std::fs::write(&cfg_path, raw.to_string()).unwrap();

        let s = Settings::load(&Some(cfg_path)).unwrap();
        // 1. 프로필 id/name/label 및 activeProfile/activeProfileId 양방향 동기화.
        assert_eq!(s.raw_str("activeProfile"), Some("p1"));
        assert_eq!(s.raw_str("activeProfileId"), Some("p1"));
        assert_eq!(s.base_url, "http://127.0.0.1:8123/v1");
        assert_eq!(s.raw["profiles"][0]["name"].as_str(), Some("p1"));

        // 2. secondBrain retrievalMode <-> retrieval.mode, extractEntities <-> compile.extractEntities.
        assert_eq!(s.raw_str("secondBrain.retrievalMode"), Some("vector"));
        assert_eq!(s.raw_str("secondBrain.retrieval.mode"), Some("vector"));
        assert!(s.raw_bool("secondBrain.extractEntities", false));
        assert!(s.raw_bool("secondBrain.compile.extractEntities", false));

        // 3. hooks.contextInjection.injectReadme <-> includeReadme.
        assert!(s.raw_bool("hooks.contextInjection.injectReadme", false));
        assert!(s.raw_bool("hooks.contextInjection.includeReadme", false));

        // 4. runtime.maxBashCallsPerRun <-> maxShellCallsPerRun.
        assert_eq!(s.raw_u64("runtime.maxBashCallsPerRun", 0), 42);
        assert_eq!(s.raw_u64("runtime.maxShellCallsPerRun", 0), 42);

        // 5. smartRouter <-> smartRouting, verification <-> completionVerification, compaction, plugins.
        assert!(s.raw_bool("smartRouter.enabled", false));
        assert_eq!(s.raw_str("smartRouter.lightModel"), Some("mini-1"));
        assert_eq!(s.raw["verification"]["commands"][0].as_str(), Some("cargo check"));
        assert_eq!(s.raw["compaction"]["targetRatio"].as_f64(), Some(0.25));
        assert!(s.raw_bool("integrations.plugins.enabled", false));

        // 6. Claude Code 형식 mcpServers 가 McpManager 및 integrations.mcp.servers 와 동일하게 동작.
        let mgr = crate::mcp::McpManager::from_settings(&s.raw);
        let srv = mgr.config("claude-style").expect("mcpServers 항목이 파싱돼야 함");
        assert_eq!(srv.transport, "http");
        assert!(!srv.enabled);
        assert_eq!(srv.env, vec![("API_KEY".into(), "dummy".into())]);
        assert_eq!(srv.headers, vec![("X-Test".into(), "1".into())]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compatibility_and_vscode_top_level_keys_bridge_cleanly() {
        let dir = std::env::temp_dir().join(format!("connect-compat-key-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        let raw = serde_json::json!({
            "compatibility": {
                "claudeCompat": {
                    "enabled": true,
                    "loadSkills": false,
                    "skillsPath": "./custom-skills"
                }
            },
            "brainPath": "C:/vault/notes",
            "theme": "dark",
            "agents": {},
            "logging": {},
            "run": {},
            "undo": {}
        });
        std::fs::write(&cfg_path, raw.to_string()).unwrap();

        let s = Settings::load(&Some(cfg_path)).unwrap();
        assert_eq!(s.raw["integrations"]["claudeCompat"]["enabled"], true);
        assert_eq!(s.raw["integrations"]["claudeCompat"]["loadSkills"], false);
        assert_eq!(s.raw["integrations"]["claudeCompat"]["skillsPath"], "./custom-skills");
        assert_eq!(s.raw_str("secondBrain.path"), Some("C:/vault/notes"));

        for quoted in ["\"C:/my vault\"", " 'C:/my vault' ", "\"C:/my vault"] {
            let mut v = serde_json::json!({ "secondBrain.path": quoted });
            normalize_settings_value(&mut v);
            assert_eq!(v["secondBrain"]["path"], "C:/my vault", "{quoted}");
        }
        assert_eq!(unquote_path("C:/Kim's notes'"), "C:/Kim's notes'");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `undo.showWarnings` 는 agent.rs 가 인코딩 손상 의심 · Undo 대상 제외 등 되돌리기 경고
    /// 카드를 보일지 결정하는 데 쓰는 유일한 설정 키다 — 오타가 나도 컴파일 타임에 안 걸린다
    /// (`raw_bool` 은 문자열 경로를 받는다). 기본값(설정 없음 → 표시)과 꺼짐을 둘 다 못 박는다.
    #[test]
    fn undo_show_warnings_key_and_default_are_pinned() {
        let dir = std::env::temp_dir().join(format!("connect-undo-warn-key-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let default_path = dir.join("default.json");
        std::fs::write(&default_path, serde_json::json!({}).to_string()).unwrap();
        let s_default = Settings::load(&Some(default_path)).unwrap();
        assert!(s_default.raw_bool("undo.showWarnings", true), "설정이 없으면 기본은 켜짐이어야 한다");

        let off_path = dir.join("off.json");
        std::fs::write(&off_path, serde_json::json!({ "undo": { "showWarnings": false } }).to_string()).unwrap();
        let s_off = Settings::load(&Some(off_path)).unwrap();
        assert!(!s_off.raw_bool("undo.showWarnings", true), "undo.showWarnings:false 는 꺼짐으로 읽혀야 한다");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_auto_continue_flags_override_raw_runtime_settings() {
        let mut s = Settings::default();
        let mut args = crate::args::CliArgs::parse(&["run".into(), "hi".into()]).unwrap();
        args.auto_continue_until_complete = Some("false".into());
        args.max_auto_continues = Some("12".into());
        s.apply_cli(&args);
        assert!(!s.raw_bool("runtime.autoContinueUntilComplete", true));
        assert_eq!(s.raw_u64("runtime.maxAutoContinues", 99), 12);

        args.auto_continue_until_complete = Some("true".into());
        args.max_auto_continues = Some("45".into());
        s.apply_cli(&args);
        assert!(s.raw_bool("runtime.autoContinueUntilComplete", false));
        assert_eq!(s.raw_u64("runtime.maxAutoContinues", 99), 45);
    }
}

#[cfg(test)]
mod qa35_config_tests {
    use super::*;

    #[test]
    fn utf16_settings_file_is_read_and_errors_name_the_file() {
        let dir = std::env::temp_dir().join(format!("cc-qa35-cfg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let utf16 = |s: &str| -> Vec<u8> {
            let mut out = vec![0xFF, 0xFE];
            for u in s.encode_utf16() {
                out.extend(u.to_le_bytes());
            }
            out
        };
        let good = dir.join("good.json");
        std::fs::write(&good, utf16(r#"{"model":"utf16-model"}"#)).unwrap();
        let s = Settings::load(&Some(good)).unwrap();
        assert_eq!(s.model, "utf16-model");
        let bad = dir.join("bad.json");
        std::fs::write(&bad, utf16("{ not json")).unwrap();
        let err = Settings::load(&Some(bad)).unwrap_err().to_string();
        assert!(err.contains("bad.json"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod plan32_tests {
    use super::*;

    /// Y-11: 손상 시크릿의 백업은 같은 내용이 이미 있으면 다시 만들지 않는다(읽을 때마다 불리는 경로).
    #[test]
    fn corrupt_secrets_backup_is_not_duplicated() {
        let dir = std::env::temp_dir().join(format!("cc-y11-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("secrets.json");
        std::fs::write(&path, "{ not json").unwrap();
        std::fs::write(dir.join("secrets.corrupt-1.bak"), "{ not json").unwrap();
        let _ = SecretStore::load_at_file(&path);
        let backups = |dir: &std::path::Path| {
            std::fs::read_dir(dir)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("secrets.corrupt-"))
                .count()
        };
        assert_eq!(backups(&dir), 1, "같은 내용의 백업이 이미 있다");
        // 다른 내용이면 새 백업을 남기고, 원본은 그대로다.
        std::fs::write(&path, "{ other broken").unwrap();
        let _ = SecretStore::load_at_file(&path);
        assert_eq!(backups(&dir), 2);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ other broken");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod known_keys_tests {
    use super::KNOWN_TOP_KEYS;

    fn sources(dir: &std::path::Path, out: &mut String) {
        for entry in std::fs::read_dir(dir).expect("source folder").flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push_str(&std::fs::read_to_string(&path).expect("source file"));
            }
        }
    }

    /// 코드가 설정에서 읽는 최상위 키는 모두 경고 대상에서 빠져 있어야 한다.
    #[test]
    fn every_top_key_the_code_reads_is_known() {
        let mut code = String::new();
        sources(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut code);
        let read = regex::Regex::new(
            r#"\braw(?:_(?:get|bool|u64|f64|str)\(\s*"|\s*\.\s*get\(\s*"|\s*\.\s*pointer\(\s*"/|\[")([A-Za-z_]+)"#,
        )
        .expect("pattern");
        // 설정 파일이 아니라 A2A 카드 원문에서 읽는 키.
        const NOT_SETTINGS: &[&str] =
            &["defaultInputModes", "supportedInterfaces", "preferredTransport", "protocolVersion", "url"];
        let mut seen = 0;
        let mut missing = std::collections::BTreeSet::new();
        for found in read.captures_iter(&code) {
            seen += 1;
            let key = found.get(1).expect("key").as_str();
            if !KNOWN_TOP_KEYS.contains(&key) && !NOT_SETTINGS.contains(&key) {
                missing.insert(key.to_string());
            }
        }
        assert!(seen > 50, "the scan no longer finds the setting reads ({seen})");
        assert!(missing.is_empty(), "read but not listed: {missing:?}");
        assert!(!KNOWN_TOP_KEYS.contains(&"toolSerch"), "a typo stays unknown");
    }
}
